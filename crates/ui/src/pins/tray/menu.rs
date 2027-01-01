use super::{shortcuts::HOTKEYS, Action, Kind, State, Status};
use ritsukage_tray_core::{MenuItem as Item, TrayMenu};

impl State {
    pub(super) fn menu(&self, status: &Status, pins: &super::super::Pins) -> TrayMenu {
        use Action::*;
        let availability = &status.availability;
        let idle = !availability.actions.busy && !availability.actions.quit;
        let can_configure = !availability.configuring && !availability.actions.quit;
        let can_control = !availability.saving && !availability.actions.quit;
        let has_pins = status.open_pins != 0;
        let item = |action, label: &str| {
            let key = HOTKEYS.iter().find(|row| row.3 == action).map(|row| row.0);
            let mut result = Item::new(action, label);
            if let Some(binding) = self
                .bindings
                .iter()
                .find(|b| Some(b.action.as_str()) == key)
            {
                result.hint.clone_from(&binding.gesture);
            }
            result
        };
        let mut items = Vec::new();
        let mut has_stop = false;
        for (index, g) in self.globals.iter().enumerate().filter(|(_, g)| g.show) {
            has_stop |= matches!(g.kind, Kind::ToggleRecording | Kind::StopRecording);
            if status.screenshot_recording && g.kind == Kind::ToggleRecording {
                items.push(Item::new(Stop, tr!(stop_recording)).enabled(can_control));
                continue;
            }
            let mut row = Item::new(Action::Global(index), &g.label)
                .enabled(availability.allows(g.kind))
                .hint(&g.gesture);
            if g.kind == Kind::ToggleGlobalShortcuts {
                row = row.checked(!status.shortcuts);
            }
            items.push(row);
        }
        if status.recording {
            if !has_stop {
                items.push(item(Stop, tr!(stop_recording)).enabled(can_control));
            }
            items.push(
                item(
                    Pause,
                    if status.paused {
                        tr!(resume_recording)
                    } else {
                        tr!(pause_recording)
                    },
                )
                .enabled(can_control),
            );
        }
        if availability.actions.busy {
            items.push(
                item(
                    Cancel,
                    if status.recording {
                        tr!(cancel_recording)
                    } else {
                        tr!(cancel_current_task)
                    },
                )
                .enabled(can_control),
            );
        }
        if !items.is_empty() {
            items.push(Item::separator());
        }
        items.push(
            item(ToggleShortcuts, tr!(disable_shortcuts))
                .enabled(can_configure)
                .checked(!status.shortcuts),
        );
        items.push(
            item(ToggleFullscreen, tr!(shortcuts_disable_in_fullscreen_games))
                .enabled(can_configure && crate::global_gesture::supported())
                .checked(status.disable_in_fullscreen),
        );
        items.push(Item::separator());
        items.push(
            Item::submenu(
                tr!(pin_count_label, status.open_pins),
                vec![
                    item(ArrangePins, tr!(bring_pins_on_screen)),
                    item(Thumbnail(true), tr!(show_all_as_thumbnails)),
                    item(Thumbnail(false), tr!(restore_full_size)),
                    item(SavePins, tr!(save_all_as)).enabled(status.can_save_all),
                    item(CloseAllPins(false), tr!(close_all_pins)),
                    item(TogglePins, tr!(pin_toggle_all)),
                    item(CloseAllPins(true), tr!(discard_all_pins)),
                ],
            )
            .enabled(idle && has_pins),
        );
        let mut group_menu = vec![
            item(CreateGroup, tr!(create_new_group)),
            item(ManagePins, tr!(manage_groups)),
            Item::separator(),
        ];
        let groups = super::super::groups::rows(&self.groups);
        for (index, (id, title, color)) in groups.into_iter().enumerate() {
            let title = if id.is_empty()
                && !self
                    .groups
                    .iter()
                    .any(|g| g.id.is_empty() && !g.name.is_empty())
            {
                tr!(ungrouped)
            } else {
                title
            };
            let (current, total) = pins.group_counts(id);
            let mut entry = item(
                Group {
                    index,
                    revision: self.group_revision,
                },
                title,
            )
            .hint(format!("{current:>2}/{total:<2}"));
            entry.group_color = color;
            if id == self.active_group {
                entry = entry.checked(true);
            }
            group_menu.push(entry);
        }
        items.push(Item::submenu(tr!(pin_groups), group_menu).enabled(idle));
        if status.deferred_pins != 0 {
            items.push(item(RestoreSession, tr!(pin_restore_previous_images)).enabled(idle));
        }
        if availability.actions.pins.0 {
            items.push(item(UnlockPins, tr!(unlock_all_pinned_images)).enabled(idle));
        }
        items.push(
            if status.hidden {
                item(ShowDashboard, tr!(pin_show_main_window))
            } else {
                item(HideDashboard, tr!(pin_hide_main_window))
            }
            .enabled(idle && (status.hidden || (can_configure && availability.can_hide))),
        );
        if !self.presets.is_empty() {
            let entries = self
                .presets
                .iter()
                .enumerate()
                .map(|(index, (_, name))| {
                    let mut entry = item(Preset(index), name);
                    if let Some(binding) = self
                        .bindings
                        .iter()
                        .find(|b| b.action.strip_prefix("preset:") == Some(name.as_str()))
                    {
                        entry.hint.clone_from(&binding.gesture);
                    }
                    entry
                })
                .collect();
            items.push(Item::submenu(tr!(presets), entries).enabled(idle && can_configure));
        }
        items.extend([
            item(ClearHistory, tr!(clear_records)).enabled(idle),
            item(Settings, crate::Tool::Settings.title()).enabled(idle && can_configure),
            Item::separator(),
            item(Help, tr!(user_guide)).enabled(idle),
        ]);
        if let Some(version) = &self.update_version {
            items.push(
                Item::new(DownloadUpdate, tr!(update_available_version, version)).enabled(idle),
            );
        }
        items.push(item(Quit, tr!(exit)).enabled(!availability.actions.quit));
        TrayMenu {
            appearance: status.appearance,
            dark: status.dark,
            accent: status.accent,
            gestures: status.gestures,
            items,
        }
    }
}
