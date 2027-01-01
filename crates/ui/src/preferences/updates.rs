use super::*;
use ritsukage_update_core::{check_for_updates, UpdateError, UpdateInfo};
use std::sync::mpsc::TryRecvError;

type CheckResult = Result<Option<UpdateInfo>, UpdateError>;

#[derive(Default)]
pub(super) struct Updates {
    pending: Option<Receiver<CheckResult>>,
    manual: bool,
    result: Option<CheckResult>,
}

impl Updates {
    pub(super) fn available(&self) -> Option<&UpdateInfo> {
        self.result
            .as_ref()?
            .as_ref()
            .ok()?
            .as_ref()
            .filter(|info| info.url.starts_with("https://"))
    }
}

impl CaptureApp {
    pub(crate) fn reset_update_check(&mut self) {
        // Dropping the old receiver prevents stale results after a channel change.
        self.preferences.updates = Updates::default();
        if self.settings.system.auto_updates
            && (self.settings.legacy_prompt_handled || self.import_candidate.is_none())
            && std::env::var_os("RITSUKAGE_TASK_HOST").is_none()
        {
            self.start_update_check(false, None);
        }
    }

    fn start_update_check(&mut self, manual: bool, manifest: Option<PathBuf>) {
        let updates = &mut self.preferences.updates;
        let preview = self.settings.system.preview_updates;
        let network = self.settings.network.clone();
        let wake = self.ctx.clone();
        let (tx, rx) = mpsc::channel();
        updates.pending = Some(rx);
        updates.manual = manual;
        std::thread::spawn(move || {
            if tx
                .send(check_for_updates(&network, preview, manifest))
                .is_ok()
            {
                wake.request_repaint_of(ViewportId::ROOT);
            }
        });
    }

    pub(crate) fn poll_update_check(&mut self) {
        let updates = &mut self.preferences.updates;
        let Some(pending) = &updates.pending else {
            return;
        };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(UpdateError::Connection),
        };
        updates.pending = None;
        if updates.manual || result.is_ok() {
            updates.result = Some(result);
        }
    }

    pub(super) fn update_buttons(&mut self, ui: &mut Ui) {
        let running = self.preferences.updates.pending.is_some();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!running, |ui| {
                if ui.button(tr!(check_for_updates)).clicked() {
                    self.start_update_check(true, None);
                }
                if ui.button("…").on_hover_text(tr!(update_manifest)).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title(tr!(update_manifest))
                        .add_filter("JSON", &["json"])
                        .pick_file()
                    {
                        self.start_update_check(true, Some(path));
                    }
                }
            });
            if let Some(update) = self.preferences.available_update() {
                if ui.button(tr!(download_update)).clicked() {
                    if let Err(e) = open(Path::new(&update.url)) {
                        self.preferences.error = e.to_string();
                    }
                }
            }
        });
        if self.preferences.updates.pending.is_some() {
            ui.weak(tr!(update_checking));
            return;
        }
        match &self.preferences.updates.result {
            Some(Ok(Some(update))) => {
                ui.label(tr!(update_available_label, update.version));
            }
            Some(Ok(None)) => {
                ui.weak(tr!(up_to_date));
            }
            Some(Err(e)) => {
                ui.colored_label(ui.visuals().error_fg_color, e.to_string());
            }
            None => {}
        }
    }
}
