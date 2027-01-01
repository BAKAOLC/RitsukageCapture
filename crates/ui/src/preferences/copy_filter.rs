use egui::{Context, Event, Key, RawInput, ViewportId};
use std::time::{Duration, Instant};

#[derive(Default)]
struct CopyFilter {
    enabled: bool,
    viewport: Option<ViewportId>,
    command_down: bool,
    command: Option<Instant>,
    release: Option<Instant>,
}

pub(super) fn configure(ctx: &Context, enabled: bool) {
    let present = ctx.with_plugin(|filter: &mut CopyFilter| {
        if filter.enabled != enabled {
            *filter = CopyFilter {
                enabled,
                ..Default::default()
            };
        }
    });
    if present.is_none() {
        ctx.add_plugin(CopyFilter {
            enabled,
            ..Default::default()
        });
    }
}

impl egui::Plugin for CopyFilter {
    fn debug_name(&self) -> &'static str {
        "CopyFilter"
    }

    fn input_hook(&mut self, _: &Context, input: &mut RawInput) {
        if !self.enabled || !input.focused {
            return;
        }
        if self.viewport != Some(input.viewport_id) {
            self.viewport = Some(input.viewport_id);
            self.release = None;
            self.command = None;
            self.command_down = false;
        }
        let now = Instant::now();
        // Preserve modifier ordering even when the whole macro arrives in one batch.
        input.events.retain(|event| {
            match event {
                Event::ModifiersChanged(modifiers) => self.set_command(modifiers.command, now),
                Event::PointerButton {
                    pressed: false,
                    modifiers,
                    ..
                } => {
                    self.release = Some(now);
                    self.command = None;
                    self.command_down = modifiers.command;
                }
                Event::Copy
                | Event::Key {
                    key: Key::C,
                    pressed: true,
                    ..
                } => {
                    if matches!(event,Event::Key {modifiers,..} if !modifiers.command) {
                        return true;
                    }
                    if self
                        .release
                        .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(300))
                        && self
                            .command
                            .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(100))
                    {
                        self.command = None;
                        self.release = None;
                        return false;
                    }
                }
                _ => {}
            }
            true
        });
    }
}

impl CopyFilter {
    fn set_command(&mut self, down: bool, now: Instant) {
        if down && !self.command_down {
            self.command = Some(now);
        }
        self.command_down = down;
    }
}
