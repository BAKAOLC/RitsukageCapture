use super::*;
use ritsukage_settings_core::network::{NetworkSettings, ProxyKind};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default)]
pub(super) struct NetworkDraft {
    edit: Option<ProxyEditor>,
}

struct ProxyEditor {
    candidate: NetworkSettings,
    port: String,
    password: String,
    reuse: bool,
    status: String,
    verification: Option<Receiver<Result<Verified, String>>>,
}

// Until settings are persisted, a new credential belongs to the verification
// job. Closing the editor or a failed save releases the unreferenced credential.
struct Verified(NetworkSettings);

impl Drop for Verified {
    fn drop(&mut self) {
        if self.0.has_password() {
            let settings = std::mem::take(&mut self.0);
            std::thread::spawn(move || {
                let _ = settings.remove_password();
            });
        }
    }
}

impl CaptureApp {
    pub(super) fn reset_network_preferences(&mut self) {
        self.preferences.network = NetworkDraft::default();
        self.commit_network(Verified(NetworkSettings::default()));
    }

    fn commit_network(&mut self, mut verified: Verified) {
        let previous =
            std::mem::replace(&mut self.settings.network, std::mem::take(&mut verified.0));
        self.persist();
        if self.previous_settings.network == self.settings.network {
            verified.0 = previous;
        } else {
            verified.0 = std::mem::replace(&mut self.settings.network, previous);
            self.preferences.error = tr!(proxy_save_failed).into();
        }
    }

    pub(super) fn network_preferences(&mut self, ui: &mut Ui) {
        let current = &self.settings.network;
        let mut protocol = current.proxy;
        let mut configure = false;
        card(ui, |ui| {
            let label = text_setting(
                tr!(network_proxy),
                current.proxy != defaults().network.proxy,
                self.settings.system.normal_weight,
            );
            field_row(ui, label, |ui| {
                let width = (ui.available_width() - 86.).clamp(85., 132.);
                ui.allocate_ui_with_layout(
                    vec2(width, 28.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        choice(
                            ui,
                            "network-protocol",
                            &mut protocol,
                            &[
                                (ProxyKind::None, tr!(no_proxy)),
                                (ProxyKind::Http, "HTTP"),
                                (ProxyKind::Socks5, "Socks5"),
                            ],
                        )
                    },
                );
                configure = ui.button(tr!(configure)).clicked();
                if current.pending {
                    ui.add(egui::Label::new(RichText::new(tr!(not_verified)).weak()).truncate());
                }
            });
        });
        if protocol != current.proxy && protocol == ProxyKind::None {
            self.reset_network_preferences();
            return;
        }
        if configure || protocol != current.proxy {
            let mut candidate = current.clone();
            candidate.proxy = if protocol == ProxyKind::None {
                ProxyKind::Socks5
            } else {
                protocol
            };
            self.preferences.network.edit = Some(ProxyEditor {
                reuse: candidate.has_password() && candidate.proxy == current.proxy,
                port: if candidate.port > 0 {
                    candidate.port.to_string()
                } else {
                    String::new()
                },
                candidate,
                password: String::new(),
                status: String::new(),
                verification: None,
            });
        }

        let Some(edit) = &mut self.preferences.network.edit else {
            return;
        };
        if let Some(rx) = &edit.verification {
            match rx.try_recv() {
                Ok(Ok(verified)) => {
                    self.preferences.network.edit = None;
                    self.commit_network(verified);
                    return;
                }
                Ok(Err(error)) => {
                    edit.status = error;
                    edit.verification = None;
                }
                Err(TryRecvError::Empty) => (),
                Err(TryRecvError::Disconnected) => {
                    edit.status = tr!(proxy_save_failed).into();
                    edit.verification = None;
                }
            }
        }
        if edit.show(ui.ctx()) {
            self.preferences.network.edit = None;
        }
    }
}

impl ProxyEditor {
    fn show(&mut self, ctx: &egui::Context) -> bool {
        let modal = egui::Modal::new(egui::Id::unique("network-proxy")).show(ctx, |ui| {
            ui.set_width(420_f32.min(ctx.content_rect().width() - 40.));
            ui.spacing_mut().item_spacing = vec2(6., 8.);
            ui.horizontal(|ui| {
                ui.label(emphasis(tr!(network_proxy)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("×").clicked() {
                        ui.close();
                    }
                });
            });
            ui.add_enabled_ui(self.verification.is_none(), |ui| {
                let mut changed = row(ui, tr!(proxy_type), |ui| {
                    choice(
                        ui,
                        "proxy-kind",
                        &mut self.candidate.proxy,
                        &[(ProxyKind::Socks5, "Socks5"), (ProxyKind::Http, "HTTP")],
                    )
                });
                changed |= row(ui, tr!(proxy_host_and_port), |ui| {
                    let width = (ui.available_width() - 72.).max(55.);
                    let host = ui.add(
                        egui::TextEdit::singleline(&mut self.candidate.host).desired_width(width),
                    );
                    let port = ui.add(
                        egui::TextEdit::singleline(&mut self.port)
                            .desired_width(66.)
                            .char_limit(5),
                    );
                    host.changed() || port.changed()
                });
                changed |= row(ui, tr!(username), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.candidate.username)
                            .desired_width(ui.available_width()),
                    )
                    .changed()
                });
                if changed {
                    self.reuse = false;
                    self.password.clear();
                    self.status.clear();
                }
                row(ui, tr!(password), |ui| {
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.password)
                                .desired_width(ui.available_width())
                                .password(true)
                                .hint_text(if self.reuse {
                                    "••••••••"
                                } else {
                                    ""
                                }),
                        )
                        .changed()
                    {
                        self.reuse = false;
                        self.status.clear();
                    }
                });
                if !self.status.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.status);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(tr!(verify)).clicked() {
                        self.verify(ctx);
                    }
                    if self.verification.is_some() {
                        ui.spinner();
                        ui.label(tr!(proxy_verifying));
                    }
                });
            });
        });
        modal.should_close()
    }
    fn verify(&mut self, ctx: &egui::Context) {
        self.candidate.port = self.port.parse().unwrap_or(0);
        self.candidate.host = self.candidate.host.trim().to_owned();
        if !self.candidate.valid_address() {
            self.status = tr!(proxy_invalid_host_or_port).into();
            return;
        }
        let mut candidate = self.candidate.clone();
        let reuse = self.reuse;
        let password = std::mem::take(&mut self.password);
        let (tx, rx) = mpsc::channel();
        self.verification = Some(rx);
        self.status.clear();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let check = || -> Result<Verified, String> {
                let password = if reuse {
                    candidate.password()?
                } else {
                    password
                };
                let client =
                    ritsukage_translation_core::ProxyClient::for_settings(&candidate, &password)?;
                client
                    .verify()
                    .map_err(|_| tr!(network_proxy_verification_failed))?;
                candidate.save_verified(&password)?;
                Ok(Verified(candidate))
            };
            let _ = tx.send(check());
            ctx.request_repaint();
        });
    }
}
