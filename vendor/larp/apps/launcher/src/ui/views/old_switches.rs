// SPDX-License-Identifier: GPL-3.0-or-later
//! Home's line about the player's own switches that are older than the version in use.

use crate::ui::app::App;
use crate::ui::app::old_switches::{OldSwitches, names, switches};
use crate::ui::theme::Palette;
use crate::ui::widgets as w;
use eframe::egui::{self, RichText, Ui};

pub fn note(ui: &mut Ui, app: &mut App, p: &Palette) {
    if app.running.is_some() {
        return;
    }
    let muted = |text: String| RichText::new(text).color(p.text_muted);
    match app.old_switches.clone() {
        None => {}
        Some(OldSwitches::Set { version, switches: set, stay, script }) => {
            let files = names(set.iter().map(|s| s.file.as_path()));
            let id = egui::Id::new("old-switches-shown");
            let mut shown = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
            ui.horizontal_wrapped(|ui| {
                ui.label(muted(format!(
                    "Note: your {files} set{} {} from before LARP {version}. If the game runs worse than before, play once without them.",
                    if files.contains(" and ") { "" } else { "s" },
                    switches(set.len()),
                )));
                if w::text_button(ui, if shown { "Hide them" } else { "Show them" }).clicked() {
                    shown = !shown;
                    ui.data_mut(|d| d.insert_temp(id, shown));
                }
                if set.iter().any(|s| !stay.contains(&s.file))
                    && w::text_button(ui, "Play without them")
                        .on_hover_text("Starts the game. The lines are kept, and you can put them back here.")
                        .clicked()
                {
                    app.play_without_old_switches();
                }
                if w::text_button(ui, "Do not mention it again").clicked() {
                    app.old_switches_answered();
                }
            });
            if shown {
                for s in &set {
                    ui.label(RichText::new(format!("{} = {}", s.key, s.value)).monospace());
                }
                ui.label(muted(
                    "Not counted: folders, and what you set on the Settings page. They stay as they are.".to_owned(),
                ));
            }
            if !stay.is_empty() {
                ui.label(muted(format!(
                    "The launcher leaves {} alone because other lines may depend on these switches. Check how the file sets your folders before changing it.",
                    names(stay.iter().map(|f| f.as_path()))
                )));
            }
            if script {
                ui.label(muted(
                    "There is a user.ps1 too. It is a program, so the launcher does not look into it. To try without it, rename it.".to_owned(),
                ));
            }
        }
        Some(OldSwitches::Aside(aside)) => {
            let confirmed = aside.iter().filter(|a| a.applied);
            let n: usize = confirmed.clone().map(|a| a.keys.len()).sum();
            let pending = aside.iter().any(|a| !a.applied);
            ui.horizontal_wrapped(|ui| {
                if n != 0 {
                    ui.label(muted(format!(
                        "Note: {} from your {} {} left out. Everything is kept in {}.",
                        switches(n),
                        names(confirmed.clone().map(|a| a.file.as_path())),
                        if n == 1 { "is" } else { "are" },
                        names(confirmed.map(|a| a.copy.as_path())),
                    )));
                    if w::text_button(ui, "Put them back").clicked() {
                        app.put_old_switches_back();
                    }
                }
                if pending {
                    ui.label(muted(format!(
                        "The launcher cannot confirm that {} still need restoration. It leaves those files alone. Review the backup copies {} by hand.",
                        names(aside.iter().filter(|a| !a.applied).map(|a| a.file.as_path())),
                        names(aside.iter().filter(|a| !a.applied).map(|a| a.copy.as_path())),
                    )));
                }
                if w::text_button(ui, if pending { "Keep copies and dismiss" } else { "Leave them out" })
                    .on_hover_text("The kept file stays")
                    .clicked()
                {
                    app.old_switches_answered();
                }
            });
        }
    }
}
