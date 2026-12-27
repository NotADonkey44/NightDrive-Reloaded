// SPDX-License-Identifier: GPL-3.0-or-later
//! The PC checks: their page, the line on Home, and the question before the game starts.

use super::overlays::{in_reach, in_window};
use crate::core::Os;
use crate::core::pccheck::{Check, Help, State, summary};
use crate::ui::app::{Action, App, Page};
use crate::ui::theme::{self, Palette};
use crate::ui::widgets as w;
use eframe::egui::{self, RichText, Ui};

/// The words on the button beside an advice.
fn button(help: Help) -> String {
    match help {
        Help::Windows(page) => format!("Open {}", page.label()),
        Help::Driver(_) => "Open the driver page".to_owned(),
        Help::ShaderHeap => "Show how to set it".to_owned(),
        Help::Recommended => "Show the recommended settings".to_owned(),
    }
}

pub fn page(ui: &mut Ui, app: &mut App, p: &Palette) {
    ui.heading("PC checks");
    ui.add_space(4.0);
    w::muted(
        ui,
        p,
        "What on this PC can make the game crash or stutter, and what you can do about it. The launcher only looks: it changes nothing and sends nothing.",
    );
    if app.os == Os::Linux {
        w::muted(ui, p, "On Linux only the memory and the graphics card are checked.");
    }
    ui.add_space(8.0);
    let found = app.pc_checks();
    let mut again = false;
    ui.horizontal_wrapped(|ui| {
        let says = match &found {
            Some(checks) => summary(checks),
            None => "Checking this PC…".to_owned(),
        };
        ui.label(theme::strong(says).size(16.0));
        ui.add_space(8.0);
        again = ui
            .add_enabled(!app.pc_pending(), egui::Button::new("Check again"))
            .clicked();
    });
    if again {
        app.read_shader_heap();
        app.check_pc_again();
    }
    let found = found.unwrap_or_default();
    let mut help = None;
    for (state, title, glyph, colour) in [
        (State::Danger, "Can end the game", "⚠", p.danger),
        (State::Look, "Worth a look", "ℹ", p.accent_text),
        (State::Unknown, "Not known, and no sign of a problem", "–", p.text_muted),
        (State::Fine, "Fine", "✔", p.success),
    ] {
        let mut checks = found.iter().filter(|c| c.state == state).peekable();
        if checks.peek().is_none() {
            continue;
        }
        w::heading(ui, p, title);
        for check in checks {
            if check.advice.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(glyph).color(colour));
                    ui.label(theme::strong(check.name));
                    ui.label(RichText::new(&check.value).color(p.text_muted));
                });
            } else {
                w::card(ui, p, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(glyph).color(colour));
                        ui.label(theme::strong(check.name));
                        ui.label(&check.value);
                    });
                    ui.label(&check.advice);
                    if let Some(offer) = check.help
                        && ui.button(button(offer)).clicked()
                    {
                        help = Some(offer);
                    }
                });
            }
        }
    }
    if let Some(help) = help {
        app.help_with_pc(help);
    }
}

/// The line on Home, when there is something it does not say already.
pub fn note(ui: &mut Ui, app: &mut App, p: &Palette) {
    let found = app.pc_findings();
    if found.is_empty() {
        return;
    }
    let danger = found.iter().any(|c| c.state == State::Danger);
    ui.horizontal_wrapped(|ui| {
        let (text, colour) = if danger {
            ("Warning: something on this PC can end the game.".to_owned(), p.text)
        } else {
            let mut names: Vec<&str> = Vec::new();
            for name in found.iter().map(|c| c.name) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            (
                format!("Note: the PC checks have advice for you: {}.", names.join(", ")),
                p.text_muted,
            )
        };
        ui.label(RichText::new(text).color(colour));
        if w::text_button(ui, "Show the PC checks").clicked() {
            app.run_action(Action::Go(Page::PcChecks));
        }
        if !danger && w::text_button(ui, "Do not mention it again").clicked() {
            app.pc_findings_seen();
        }
    });
}

/// PLAY, and something found just now can end the game.
pub fn question(ctx: &egui::Context, app: &mut App, p: &Palette) {
    let Some(found) = app.pc.question.clone() else {
        return;
    };
    let (mut show, mut start, mut cancel) = (false, false, false);
    let modal = egui::Modal::new(egui::Id::new("pc-question")).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 64.0).min(520.0));
        in_window(ctx, ui, |ui| {
            ui.label(theme::heavy("The game may not run well on this PC right now").size(20.0));
            for Check { name, value, advice, .. } in &found {
                ui.label(theme::strong(format!("{name}: {value}")));
                ui.label(advice);
                ui.add_space(4.0);
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                cancel = in_reach(ui.button("Cancel"));
                start = in_reach(ui.button("Play anyway"));
                show = in_reach(w::primary(ui, p, "Show the PC checks"));
            });
        });
    });
    if show {
        app.pc.question = None;
        app.run_action(Action::Go(Page::PcChecks));
    } else if start {
        app.play_on_this_pc();
    } else if cancel || modal.should_close() {
        // Nothing starts; the next PLAY looks again.
        app.pc.question = None;
    }
}
