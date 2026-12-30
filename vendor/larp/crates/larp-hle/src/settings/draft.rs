//! Changes made in the menu's new look that are not applied yet.
//!
//! While [`edit`] runs, what the menu sets is shown as set but written to no
//! file: this keeps what each thing changed was before. An option the title
//! or the layer takes at once is also shown at once, as a preview. [`apply`]
//! writes all of it and gives the title the rest, [`discard`] puts all of it
//! back. The files never hold a change that waits here: what else is saved
//! meanwhile is saved without it (`menu::set_value`, `menu::change`).

use std::collections::BTreeMap;

use larp_game::settings::{Target, When};

use super::{Pick, State, extra, menu};
use crate::modules::gameinput::mouse;

#[derive(Default)]
pub(super) struct Draft {
    /// What is set now waits here instead of being saved ([`edit`]).
    pub(super) on: bool,
    /// The file's pick of each option changed, by its index.
    opts: BTreeMap<usize, Pick>,
    /// What the menu's own file has for each key changed.
    pub(super) values: BTreeMap<String, Option<String>>,
    /// The new value of each option of `controls.ini` changed, as the file
    /// writes it. No input reaches the title while the menu is open, so
    /// there is nothing to preview.
    controls: BTreeMap<&'static str, String>,
    /// Something applied needs a new start of the title, and the player was
    /// not asked about it yet ([`take_restart`]): what is applied after it
    /// may have failed.
    restart: bool,
}

/// Runs `f`, what it sets waiting to be applied.
pub(super) fn edit<R>(s: &mut State, f: impl FnOnce(&mut State) -> R) -> R {
    let was = std::mem::replace(&mut s.menu.draft.on, true);
    let done = f(s);
    s.menu.draft.on = was;
    done
}

/// How many changes wait.
pub(super) fn count(s: &State) -> usize {
    let d = &s.menu.draft;
    d.opts.len() + d.values.len() + d.controls.len()
}

pub(super) fn has_opt(s: &State, o: usize) -> bool {
    s.menu.draft.opts.contains_key(&o)
}

/// Whether the start option or value of the menu's own file `key` waits.
pub(super) fn has(s: &State, key: &str) -> bool {
    s.menu.draft.values.contains_key(key) || s.menu.draft.controls.contains_key(key)
}

/// Option `o` becomes `to`, waiting.
pub(super) fn set_opt(s: &mut State, o: usize, to: Pick) {
    let was = s.opts[o].wanted;
    if was == to {
        return;
    }
    // An inherited gradient shows the preview of Vignette. Its saved
    // choice is still Auto, even if the preview has changed since opening.
    let file = if s.opts[o].def.key == "screen_gradient"
        && super::legacy_screen_gradient_pick(&s.file, &s.opts).is_some()
    {
        None
    } else {
        s.menu.draft.opts.get(&o).copied().unwrap_or(was)
    };
    if file == to {
        s.menu.draft.opts.remove(&o);
    } else {
        s.menu.draft.opts.insert(o, file);
    }
    preview(s, o, to);
}

/// Shows option `o` as `to`, in the title too where the change can be undone.
fn preview(s: &mut State, o: usize, to: Pick) {
    // Either request can retry generation after a black screen. Discard can
    // restore the old choice but cannot take back that retry.
    if s.opts[o].when(s.live) == When::Now
        && !matches!(s.opts[o].def.target, Target::FrameGeneration | Target::FrameGenerator)
    {
        menu::stage_without_file(s, o, to);
    } else {
        s.opts[o].wanted = to;
    }
    let key = s.opts[o].def.key;
    if key == "vignette" || (key == "screen_gradient" && to.is_none()) {
        menu::follow_legacy_screen_gradient(s);
    }
}

/// Notes that `key` of the menu's own file goes from `was` to `to`.
pub(super) fn note_value(s: &mut State, key: &str, was: Option<String>, to: Option<&str>) {
    let file = s.menu.draft.values.remove(key).unwrap_or(was);
    if file.as_deref() != to {
        s.menu.draft.values.insert(key.to_owned(), file);
    }
}

/// The value an option of `controls.ini` has now, as the file writes it.
fn control_now(key: &str) -> String {
    let switch = |on: bool| if on { "1" } else { "0" }.to_owned();
    match key {
        "sensitivity" => format!("{:.2}", mouse::look_sensitivity()),
        "invert_y" => switch(mouse::look_invert_y()),
        "wheel_invert" => switch(mouse::wheel_invert()),
        "keyboard_driving" => switch(mouse::keyboard_driving_wanted()),
        "vehicle_auto_center" => mouse::vehicle_auto_center_mode().ini_value().to_owned(),
        _ => unreachable!("{key} is no option of the menu's"),
    }
}

/// The value an option of `controls.ini` is shown with.
pub(super) fn control(s: &State, key: &str) -> String {
    s.menu.draft.controls.get(key).cloned().unwrap_or_else(|| control_now(key))
}

pub(super) fn sensitivity(s: &State) -> f32 {
    s.menu.draft.controls.get("sensitivity").and_then(|v| v.parse().ok()).unwrap_or_else(mouse::look_sensitivity)
}

/// An option of `controls.ini` becomes `to`, waiting.
pub(super) fn set_control(s: &mut State, key: &'static str, to: &str) {
    let to = match key {
        "sensitivity" => {
            let to: f32 = to.parse().unwrap_or(1.0);
            format!("{:.2}", to.clamp(mouse::MIN_SENS, mouse::MAX_SENS))
        }
        _ => to.to_owned(),
    };
    if to == control_now(key) {
        s.menu.draft.controls.remove(key);
    } else {
        s.menu.draft.controls.insert(key, to);
    }
}

fn save_control(key: &str, to: &str) -> Result<(), String> {
    match key {
        "sensitivity" => mouse::set_sensitivity(to.parse().unwrap_or(1.0)),
        "invert_y" => mouse::set_invert_y(to == "1"),
        "wheel_invert" => mouse::set_wheel_invert(to == "1"),
        "keyboard_driving" => mouse::set_keyboard_driving(to == "1"),
        "vehicle_auto_center" => mouse::set_vehicle_auto_center_mode(mouse::AutoCenterMode::parse(to).unwrap_or_default()),
        _ => unreachable!("{key} is no option of the menu's"),
    }
    .map(|_| ())
}

/// Whether the title takes `key` of the menu's own file or of `controls.ini` only at its start.
fn at_start(key: &str) -> bool {
    match extra::start(key) {
        Some(i) => key != "display_mode" && !extra::live_now(&extra::STARTS[i]),
        None => key == "console",
    }
}

/// Whether what waits needs a new start of the title once it is applied: the
/// options, and the values of the menu's own file.
fn needs_restart(s: &State) -> [bool; 2] {
    let d = &s.menu.draft;
    [
        d.opts.keys().any(|&o| {
            let opt = &s.opts[o];
            opt.wanted != opt.running && matches!(opt.when(s.live), When::Start(_))
        }),
        d.values.keys().any(|key| at_start(key)),
    ]
}

/// Saves the options of `controls.ini` that wait, one after the other. One that
/// cannot be saved still waits, with those after it.
fn save_controls(
    d: &mut Draft,
    at_start: impl Fn(&str) -> bool,
    mut save: impl FnMut(&str, &str) -> Result<(), String>,
) -> Result<(), String> {
    while let Some((&key, to)) = d.controls.first_key_value() {
        save(key, to)?;
        println!("settings       menu: {key} -> {to}");
        d.restart |= key == "vehicle_auto_center" && at_start(key);
        d.controls.remove(key);
    }
    Ok(())
}

/// Whether to ask for a restart now, for all that was applied since the last
/// time. It is asked once.
pub(super) fn take_restart(s: &mut State) -> bool {
    std::mem::take(&mut s.menu.draft.restart)
}

/// Saves all that waits and gives the title what it takes while it runs:
/// how many changes. What could not be saved still waits. Whether what was
/// saved needs a restart is kept for [`take_restart`].
pub(super) fn apply(s: &mut State) -> Result<usize, String> {
    let (n, [opts, values]) = (count(s), needs_restart(s));

    let picks: Vec<(usize, Pick)> = s.menu.draft.opts.keys().map(|&o| (o, s.opts[o].wanted)).collect();
    let files = std::mem::take(&mut s.menu.draft.opts);
    for (&o, &file) in &files {
        s.opts[o].wanted = file;
    }
    if let Err(e) = menu::change_many(s, picks.iter().copied()) {
        for (o, to) in picks {
            s.opts[o].wanted = to;
        }
        s.menu.draft.opts = files;
        return Err(format!("settings.ini: {e}"));
    }
    s.menu.draft.restart |= opts;
    if picks.iter().any(|&(o, _)| s.opts[o].def.key == "upscaler") {
        menu::queue_taa(s);
    }

    let keys: Vec<String> = s.menu.draft.values.keys().cloned().collect();
    if !keys.is_empty() {
        let files = std::mem::take(&mut s.menu.draft.values);
        if let Err(e) = menu::set_values(s, []) {
            s.menu.draft.values = files;
            return Err(format!("menu_style.ini: {e}"));
        }
        s.menu.draft.restart |= values;
        for key in keys {
            println!("settings       menu: {key} -> {}", menu::value(s, &key).as_deref().unwrap_or("default"));
            if key == "display_mode" {
                extra::at_once(s, &key);
            }
        }
    }

    save_controls(&mut s.menu.draft, at_start, save_control).map_err(|e| format!("controls.ini: {e}"))?;
    Ok(n)
}

/// Puts all that waits back to what the files have. How many changes.
pub(super) fn discard(s: &mut State) -> usize {
    let n = count(s);
    s.menu.draft.controls.clear();
    for (o, file) in std::mem::take(&mut s.menu.draft.opts) {
        preview(s, o, file);
    }
    for (key, file) in std::mem::take(&mut s.menu.draft.values) {
        menu::put_value(s, &key, file);
        if key != "display_mode" {
            extra::at_once(s, &key);
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each control is saved on its own: what the saved ones need is kept although a later one
    /// could not be saved, whether the rest is applied after that or discarded.
    #[test]
    fn a_saved_control_asks_for_its_restart_although_the_next_one_fails() {
        for (first, restart) in [("vehicle_auto_center", true), ("invert_y", false)] {
            let mut d = Draft::default();
            d.controls.extend([(first, "off".to_owned()), ("wheel_invert", "1".to_owned())]);
            let mut saved = Vec::new();
            let result = save_controls(&mut d, |_| true, |key, _| {
                if key == "wheel_invert" {
                    return Err("in use".to_owned());
                }
                saved.push(key.to_owned());
                Ok(())
            });
            assert_eq!((result, saved), (Err("in use".to_owned()), vec![first.to_owned()]));
            assert_eq!(d.controls.keys().copied().collect::<Vec<_>>(), ["wheel_invert"], "only this one still waits");
            assert_eq!(d.restart, restart, "{first}");
            save_controls(&mut d, |_| true, |_, _| Ok(())).unwrap();
            assert_eq!((d.controls.len(), d.restart), (0, restart), "{first}");
        }
        let mut live = Draft::default();
        live.controls.insert("vehicle_auto_center", "off".to_owned());
        save_controls(&mut live, |_| false, |_, _| Ok(())).unwrap();
        assert!(!live.restart, "taken while the game runs");
    }
}
