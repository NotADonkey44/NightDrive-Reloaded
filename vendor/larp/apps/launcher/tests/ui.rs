// SPDX-License-Identifier: GPL-3.0-or-later
//! The screens driven headless: keyboard-only onboarding and Home, the accessibility
//! tree of every page in both looks, text scaling, and the footer links.

mod common;

use common::scratch;
use eframe::egui::{self, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use larpcity_launcher::core::config::{AppDirs, Config, ConsoleProfile, Theme};
use larpcity_launcher::core::gpu::{Adapter, GpuInfo, Vendor};
use larpcity_launcher::core::net::Net;
use larpcity_launcher::core::settings_schema::Target;
use larpcity_launcher::demo;
use larpcity_launcher::ui::Shell;
use larpcity_launcher::ui::app::{App, NoticeKind, Page};
use std::time::{Duration, Instant};

type H = Harness<'static, Shell>;

fn harness(app: App, size: [f32; 2]) -> H {
    let mut h = Harness::builder()
        .with_size(egui::vec2(size[0], size[1]))
        .build_state(|ctx, shell: &mut Shell| shell.ui(ctx), Shell::new(app));
    h.run_steps(3);
    h
}

/// A launcher over the made-up setup, already past onboarding.
fn demo_app(tag: &str) -> App {
    let d = demo::build(&scratch(tag).join("demo"));
    let mut cfg = Config::load(&d.dirs);
    cfg.onboarded = true;
    cfg.save(&d.dirs).unwrap();
    let mut app = App::new(d.dirs, Net::new(false), GpuInfo::default());
    app.dry_open = true;
    app.cfg.auto_save_copies = false; // PLAY starts at once.
    app
}

/// Role and spoken name of the control that has keyboard focus.
fn focused(h: &H) -> Option<(egui::accesskit::Role, String)> {
    h.root()
        .query_all_by(|n| n.is_focused() && n.role() != egui::accesskit::Role::Window)
        .next()
        .map(|n| {
            let node = n.accesskit_node();
            (
                node.role(),
                node.label().or_else(|| node.value()).unwrap_or_default(),
            )
        })
}

fn press(h: &mut H, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

/// Presses Tab until the focused control's name contains `name`; the names passed on the way.
fn tab_to(h: &mut H, name: &str) -> Vec<String> {
    let mut seen = Vec::new();
    for _ in 0..120 {
        press(h, Key::Tab);
        let label = focused(h).map(|f| f.1).unwrap_or_default();
        if label.contains(name) {
            return seen;
        }
        seen.push(label);
    }
    panic!("Tab never reached {name:?}; it passed {seen:?}");
}

fn has(h: &H, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

/// Whether "Start without any mods" does anything on this system: LARP's Linux start
/// script does not pass the switch on, and the launcher says so instead of writing it.
fn no_mods_is_used(h: &H) -> bool {
    let setting = larpcity_launcher::core::settings_schema::Setting::by_key("LARP_NO_MODS");
    h.state().app.setting_unused(setting.unwrap()).is_none()
}

/// Clicks the control named `name` after scrolling it into view: on a long page a
/// click only lands on what is on screen.
fn click_in_view(h: &mut H, name: &str) {
    h.get_by_label(name).scroll_to_me();
    h.run_steps(24);
    h.get_by_label(name).click();
    h.run_steps(3);
}

#[test]
fn onboarding_and_home_with_the_keyboard_only() {
    let home = scratch("ui-keys");
    let d = demo::build(&home.join("demo"));
    // A first start: nothing chosen yet, but a Larp folder is known (as when bundled in the zip).
    // Keep the demo saves in view even where data lives under the user's home.
    let dirs = d.dirs.clone();
    Config {
        larp_root: d.larp_root.to_string_lossy().into_owned(),
        ..Config::default()
    }
    .save(&dirs)
    .unwrap();
    let mut app = App::new(dirs, Net::new(false), GpuInfo::default());
    app.dry_open = true;
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, "Select Your Game Folder") && has(&h, "Step 1 of 4"));

    // Step 1: the folder can be typed; the dialog button is not the only way.
    let before = tab_to(&mut h, "Or type the folder path");
    assert!(before.iter().any(|l| l == "Choose Folder"), "{before:?}");
    assert!(
        before.iter().all(|l| !l.is_empty()),
        "every stop on the way has a name: {before:?}"
    );
    h.event(egui::Event::Text("Z:\\no such folder".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().app.onboarding_step, 0);
    assert!(has(&h, "Problem:"), "a wrong folder is explained in words");
    h.state_mut().app.path_input.clear();
    tab_to(&mut h, "Or type the folder path");
    h.event(egui::Event::Text(d.game_dir.to_string_lossy().into_owned()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(
        h.state().app.onboarding_step,
        1,
        "{:?}",
        h.state().app.onboarding_error
    );
    assert!(
        has(&h, demo::TITLE),
        "the title comes from the game's own manifest"
    );
    assert!(has(&h, "Step 2 of 4") && has(&h, "Default · data") && has(&h, "Default · cache"));

    // Step 2, 3 and 4.
    tab_to(&mut h, "Continue");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().app.onboarding_step, 2);
    assert!(has(&h, PC_STEP) && has(&h, "Step 3 of 4"));
    tab_to(&mut h, "Continue");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().app.onboarding_step, 3);
    assert!(has(&h, "Choose Your Look"));
    tab_to(&mut h, "Light");
    assert_eq!(focused(&h).unwrap().0, egui::accesskit::Role::RadioButton);
    press(&mut h, Key::Space);
    assert_eq!(h.state().app.cfg.theme, Theme::Light);
    assert!(
        has(&h, "Light, selected"),
        "the choice is in the card's name, not only in its outline"
    );
    tab_to(&mut h, "Dark");
    press(&mut h, Key::Space);
    assert_eq!(h.state().app.cfg.theme, Theme::Dark);
    tab_to(&mut h, "Get Started");
    press(&mut h, Key::Enter);
    assert!(h.state().app.cfg.onboarded);
    assert_eq!(h.state().app.page, Page::Home);
    assert!(
        Config::load(&h.state().app.dirs).onboarded,
        "saved for the next start"
    );

    // Home: tabs, then PLAY. The "game" is the demo's stand-in script.
    assert!(has(&h, "CURRENT GAME") && has(&h, demo::TITLE) && has(&h, "Sessions Played"));
    let before = tab_to(&mut h, "PLAY");
    assert!(
        before.iter().all(|l| !l.is_empty()),
        "every stop before PLAY has a name: {before:?}"
    );
    for tab in ["Home", "Mods", "Achievements", "Settings", "Console"] {
        assert!(
            before.iter().any(|l| l.ends_with(tab)),
            "{tab} is reachable: {before:?}"
        );
    }
    press(&mut h, Key::Enter);
    // As it comes, the saves are copied first.
    let app = &h.state().app;
    assert!(
        app.copies.starting() || app.running.is_some() || app.last_session.is_some(),
        "{:?}",
        app.notices
    );
    let start = Instant::now();
    while h.state().app.last_session.is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the stand-in did not end"
        );
        std::thread::sleep(Duration::from_millis(30));
        h.run_steps(1);
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        h.state()
            .app
            .console
            .snapshot()
            .iter()
            .any(|l| l.contains("stand-in, no game is started"))
    );

    // Ctrl+K: search, arrow keys, Enter, Escape.
    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    h.key_press_modifiers(ctrl, Key::K);
    h.run_steps(3);
    assert!(h.state().app.search_open);
    assert_eq!(
        focused(&h).map(|f| f.0),
        Some(egui::accesskit::Role::TextInput),
        "typing goes straight into the search field"
    );
    h.event(egui::Event::Text("console".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert!(!h.state().app.search_open);
    assert_eq!(h.state().app.page, Page::Console);
    h.key_press_modifiers(ctrl, Key::K);
    h.run_steps(3);
    h.event(egui::Event::Text("frame gen".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(
        h.state().app.page,
        Page::Settings,
        "a setting found by search opens Settings at that row"
    );
    h.key_press_modifiers(ctrl, Key::K);
    h.run_steps(3);
    assert!(h.state().app.search_open);
    press(&mut h, Key::Escape);
    assert!(!h.state().app.search_open, "Escape closes the search");
}

#[test]
fn every_control_on_every_page_has_a_name() {
    use egui::accesskit::Role;
    let mut h = harness(demo_app("ui-names"), [1400.0, 800.0]);
    let interactive = [
        Role::Button,
        Role::CheckBox,
        Role::RadioButton,
        Role::ComboBox,
        Role::TextInput,
        Role::MultilineTextInput,
        Role::Link,
        Role::Slider,
        Role::SpinButton,
    ];
    let mut summary = String::new();
    let mut shown = std::collections::BTreeSet::new();
    // Collected and reported together, so one run shows everything there is to fix.
    let mut problems = std::collections::BTreeSet::new();
    for theme in [Theme::Dark, Theme::Light] {
        for page in [
            Page::Home,
            Page::Mods,
            Page::Achievements,
            Page::Settings,
            Page::Console,
            Page::Versions,
            Page::PcChecks,
            Page::About,
        ] {
            {
                let app = &mut h.state_mut().app;
                app.cfg.theme = theme;
                app.page = page;
                app.notices.clear();
                app.notify(NoticeKind::Error, "Example problem");
            }
            h.run_steps(3);
            let (mut controls, mut nodes) = (0, 0);
            for node in h.root().query_all_by(|_| true) {
                nodes += 1;
                let n = node.accesskit_node();
                shown.extend(n.label().unwrap_or_default().chars());
                if interactive.contains(&n.role()) {
                    controls += 1;
                    let name = n.label().unwrap_or_default();
                    if name.trim().is_empty() {
                        problems.insert(format!("{page:?}: a {:?} without a name", n.role()));
                    }
                }
            }
            if controls < 8 {
                problems.insert(format!("{page:?} exposes only {controls} controls"));
            }
            if !has(&h, "Problem:") {
                problems.insert(format!(
                    "{page:?}: a message does not carry its kind as a word"
                ));
            }
            // The whole page by keyboard: one full round of Tab only ever lands on named controls.
            let mut stops = 0;
            let mut first = None;
            for _ in 0..400 {
                press(&mut h, Key::Tab);
                let Some((role, name)) = focused(&h) else {
                    continue;
                };
                if name.trim().is_empty() {
                    problems.insert(format!("{page:?}: Tab stops on a {role:?} without a name"));
                    continue;
                }
                if first.as_ref() == Some(&(role, name.clone())) && stops > 2 {
                    break;
                }
                first.get_or_insert((role, name));
                stops += 1;
            }
            summary.push_str(&format!(
                "{theme:?} {page:?}: {nodes} nodes, {controls} named controls, {stops} Tab stops\n"
            ));
        }
    }
    // Onboarding, each step.
    h.state_mut().app.cfg.onboarded = false;
    h.state_mut().app.first_window.asked = true;
    for step in 0..5 {
        h.state_mut().app.onboarding_step = step;
        h.run_steps(3);
        let mut controls = 0;
        for node in h.root().query_all_by(|_| true) {
            let n = node.accesskit_node();
            shown.extend(n.label().unwrap_or_default().chars());
            if interactive.contains(&n.role()) {
                controls += 1;
                if n.label().unwrap_or_default().trim().is_empty() {
                    problems.insert(format!(
                        "onboarding step {step}: a {:?} without a name",
                        n.role()
                    ));
                }
            }
        }
        summary.push_str(&format!(
            "Onboarding step {}: {controls} named controls\n",
            step + 1
        ));
    }
    // Every character on screen exists in the bundled fonts: no empty boxes for icons.
    let font = egui::FontId::proportional(14.0);
    let missing: String = shown
        .iter()
        .filter(|c| !c.is_control() && !h.ctx.fonts_mut(|f| f.has_glyph(&font, **c)))
        .collect();
    if !missing.is_empty() {
        problems.insert(format!("no glyph in the bundled fonts for: {missing:?}"));
    }
    assert!(shown.len() > 60);
    std::fs::write(
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("accessibility-summary.txt"),
        summary,
    )
    .unwrap();
    assert!(problems.is_empty(), "{problems:#?}");
}

/// A first start for a player who has nothing of LARP's yet but the program.
fn new_player(tag: &str) -> (demo::Demo, AppDirs, std::path::PathBuf) {
    let home = scratch(tag);
    let d = demo::build(&home.join("demo"));
    let data = App::new(d.dirs.clone(), Net::new(false), GpuInfo::default()).places().data;
    std::fs::remove_dir_all(&data).unwrap();
    let dirs = d.dirs.clone();
    Config {
        larp_root: d.larp_root.to_string_lossy().into_owned(),
        ..Config::default()
    }
    .save(&dirs)
    .unwrap();
    (d, dirs, data.join(demo::PROFILE).join("menu_style.ini"))
}

fn first_start(dirs: &AppDirs, d: &demo::Demo) -> H {
    let mut app = App::new(dirs.clone(), Net::new(false), GpuInfo::default());
    app.dry_open = true;
    app.path_input = d.game_dir.to_string_lossy().into_owned();
    harness(app, [1400.0, 800.0])
}

fn click(h: &mut H, name: &str) {
    h.get_by_label(name).click();
    h.run_steps(3);
}

const QUESTION: &str = "How Should the Game Open?";
const PC_STEP: &str = "Check Your PC";

#[test]
fn a_new_player_is_asked_once_how_the_game_opens() {
    for (answer, mode) in [(None, "borderless"), (Some("Window"), "windowed")] {
        let (d, dirs, file) = new_player("ui-first-window");
        let mut h = first_start(&dirs, &d);
        assert!(has(&h, "Step 1 of 5"));
        click(&mut h, "Use this folder");
        assert!(has(&h, "Step 2 of 5"));
        click(&mut h, "Continue");
        assert!(has(&h, PC_STEP) && has(&h, "Step 3 of 5"));
        click(&mut h, "Continue");
        assert!(has(&h, QUESTION) && has(&h, "Step 4 of 5"));
        // The answer that Continue takes is marked, in words too.
        assert!(has(&h, "Full screen, selected") && !has(&h, "Window, selected"));
        assert!(has(&h, "in Settings under Window mode"));
        if let Some(name) = answer {
            // With the keyboard, there and back and there again.
            for name in [name, "Full screen", name] {
                tab_to(&mut h, name);
                assert_eq!(focused(&h).unwrap().0, egui::accesskit::Role::RadioButton);
                press(&mut h, Key::Space);
                assert!(has(&h, &format!("{name}, selected")));
            }
        }
        click(&mut h, "Continue");
        assert!(has(&h, "Choose Your Look") && has(&h, "Step 5 of 5"));
        click(&mut h, "Back");
        assert!(has(&h, QUESTION), "Back leads to the question");
        click(&mut h, "Continue");
        assert!(!file.exists(), "nothing is written before the end");
        click(&mut h, "Get Started");
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("display_mode = {mode}\n"));

        // Settings has it, it can be changed there, and it is not asked again.
        let app = &mut h.state_mut().app;
        let setting = larpcity_launcher::core::settings_schema::Setting::by_key("LARP_DISPLAY_MODE").unwrap();
        assert_eq!(app.setting_value(setting).as_deref(), Some(mode));
        app.set_setting(setting, Some("windowed"));
        drop(h);
        let h = first_start(&dirs, &d);
        assert!(!has(&h, "Step 1") && !has(&h, QUESTION));
        assert_eq!(h.state().app.cfg.first_full_screen, None);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "display_mode = windowed\n");
    }
}

#[test]
fn a_player_with_settings_is_not_asked_and_nothing_changes() {
    // What is there in the profile's folder, or the line in the file of variables.
    for (name, text) in [
        ("menu_style.ini", "style = new\n"),
        ("settings.ini", "[picture]\nhdr = on\n"),
        ("saves/0001/slot.bin", "a save"),
        ("", "LARP_DISPLAY_MODE=windowed\n"),
    ] {
        let (d, dirs, file) = new_player("ui-first-known");
        let env = App::new(dirs.clone(), Net::new(false), GpuInfo::default()).places().env_file;
        let there = match name {
            "" => env,
            name => file.with_file_name(name),
        };
        std::fs::create_dir_all(there.parent().unwrap()).unwrap();
        std::fs::write(&there, text).unwrap();

        let mut h = first_start(&dirs, &d);
        assert!(has(&h, "Step 1 of 4"), "{name}");
        click(&mut h, "Use this folder");
        click(&mut h, "Continue");
        click(&mut h, "Continue");
        assert!(has(&h, "Choose Your Look") && has(&h, "Step 4 of 4"), "{name}");
        click(&mut h, "Get Started");
        assert!(h.state().app.cfg.onboarded);
        assert_eq!(h.state().app.cfg.first_full_screen, None);
        assert_eq!(std::fs::read_to_string(&there).unwrap(), text);
        assert!(there == file || !file.exists(), "{name}");
    }
    // Nor is a player whose setup is over, whatever is in the folder.
    let (d, dirs, file) = new_player("ui-first-over");
    let mut cfg = Config::load(&dirs);
    cfg.onboarded = true;
    cfg.save(&dirs).unwrap();
    let h = first_start(&dirs, &d);
    assert!(!has(&h, QUESTION) && !has(&h, "Step 1"));
    assert!(!file.exists());
}

#[test]
fn a_setup_closed_half_way_has_written_nothing_and_asks_again() {
    let (d, dirs, file) = new_player("ui-first-closed");
    let mut h = first_start(&dirs, &d);
    click(&mut h, "Use this folder");
    click(&mut h, "Continue");
    click(&mut h, "Continue");
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "Window").click();
    h.run_steps(3);
    assert!(has(&h, "Window, selected"));
    click(&mut h, "Continue");
    drop(h);
    assert!(!file.exists());
    let cfg = Config::load(&dirs);
    assert!(!cfg.onboarded && cfg.first_full_screen.is_none());

    let mut h = first_start(&dirs, &d);
    assert!(has(&h, "Step 1 of 5"));
    click(&mut h, "Use this folder");
    click(&mut h, "Continue");
    click(&mut h, "Continue");
    assert!(has(&h, QUESTION) && has(&h, "Full screen, selected"));
}

#[test]
fn first_window_choice_is_kept_when_settings_cannot_be_written() {
    let (d, dirs, file) = new_player("ui-first-write-blocked");
    let mut h = first_start(&dirs, &d);
    click(&mut h, "Use this folder");
    click(&mut h, "Continue");
    click(&mut h, "Continue");
    assert!(has(&h, QUESTION));

    h.state_mut()
        .app
        .unreadable
        .push((Target::Env, "simulated read failure".to_owned()));
    click(&mut h, "Continue");
    click(&mut h, "Get Started");

    assert_eq!(h.state().app.cfg.first_full_screen, Some(true));
    assert_eq!(Config::load(&dirs).first_full_screen, Some(true));
    assert!(!file.exists());
}

/// The setup can be over before there is a LARP: it is downloaded afterwards.
#[test]
fn the_answer_waits_for_a_larp_without_settings() {
    for played in [false, true] {
        let (d, dirs, file) = new_player("ui-first-later");
        let away = d.home.join("not here yet");
        std::fs::rename(&d.larp_root, &away).unwrap();
        let mut h = first_start(&dirs, &d);
        click(&mut h, "Use this folder");
        click(&mut h, "Continue");
        click(&mut h, "Continue");
        assert!(has(&h, QUESTION));
        click(&mut h, "Continue");
        click(&mut h, "Get Started");
        drop(h);
        assert!(!file.exists());
        assert_eq!(Config::load(&dirs).first_full_screen, Some(true));

        std::fs::rename(&away, &d.larp_root).unwrap();
        if played {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "style = new\n").unwrap();
        }
        let app = App::new(dirs.clone(), Net::new(false), GpuInfo::default());
        assert_eq!(app.cfg.first_full_screen, None);
        assert_eq!(Config::load(&dirs).first_full_screen, None);
        let expected = if played { "style = new\n" } else { "display_mode = borderless\n" };
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
    }
}

#[test]
fn the_achievements_page_says_why_there_are_no_names() {
    let pack = scratch("ui-pack").join("pack");
    std::fs::create_dir_all(&pack).unwrap();
    let file = pack.join("achievements.json");
    let mut h = harness(demo_app("ui-ach"), [1400.0, 800.0]);
    h.state_mut().app.page = Page::Achievements;
    h.run_steps(3);
    assert!(has(&h, "Names not installed"));

    // The pack chosen, with the file missing, damaged and good in turn.
    h.state_mut().app.cfg.achievements_pack = pack.to_string_lossy().into_owned();
    h.state_mut().app.reload_files();
    let why = |h: &Harness<'_, Shell>| h.state().app.achievement_names.clone();
    assert!(why(&h).unwrap().contains("has no achievements.json"));
    std::fs::write(&file, "[1,").unwrap();
    // Drawing alone does not read the pack again.
    h.run_steps(3);
    assert!(why(&h).unwrap().contains("has no achievements.json"));
    h.state_mut().app.reload_files();
    assert!(why(&h).unwrap().contains("cannot be used"));
    std::fs::write(&file, r#"{"achievements":[{"id":1,"name":"First Steps"}]}"#).unwrap();
    h.state_mut().app.reload_files();
    h.run_steps(3);
    assert_eq!(why(&h), None);
    assert!(!has(&h, "Names not installed") && has(&h, "First Steps"));

    // Without the pack the note is back.
    h.state_mut().app.cfg.achievements_pack.clear();
    h.state_mut().app.reload_files();
    assert!(why(&h).unwrap().contains("choose a folder"));
}

#[test]
fn pages_survive_large_text_and_a_small_window() {
    let mut h = harness(demo_app("ui-scale"), [860.0, 560.0]);
    for scale in [0.8, 1.0, 2.0] {
        h.state_mut().app.cfg.text_scale = scale;
        h.state_mut().app.cfg.reduced_motion = scale > 1.5;
        for page in [
            Page::Home,
            Page::Mods,
            Page::Achievements,
            Page::Settings,
            Page::Console,
            Page::Versions,
            Page::PcChecks,
            Page::About,
        ] {
            h.state_mut().app.page = page;
            h.run_steps(3);
            assert!(
                has(&h, "Support on Ko-fi"),
                "{page:?} at {scale}: the footer stays"
            );
        }
        for step in 0..5 {
            h.state_mut().app.cfg.onboarded = false;
            // Reads the files once, and sees that this player has saves and is not asked.
            h.state_mut().app.look_for_setup();
            h.state_mut().app.first_window.asked = true;
            h.state_mut().app.onboarding_step = step;
            h.run_steps(3);
            assert!(has(&h, &format!("Step {} of 5", step + 1)));
        }
        h.state_mut().app.cfg.onboarded = true;
    }
    assert_eq!(
        h.ctx.zoom_factor(),
        2.0,
        "the text size setting scales the whole interface"
    );
}

/// A line in user.env that keeps F10 from changing a setting is named on the page,
/// and the button beside it moves the choice to F10's own file.
#[test]
fn a_setting_that_f10_cannot_change_is_named_with_a_way_out() {
    use larpcity_launcher::core::Os;
    let mut app = demo_app("ui-f10");
    app.os = Os::Windows;
    let env = app.larp_root().join("user.env");
    std::fs::write(&env, "LARP_FRAME_GENERATION=2x\r\nLARP_NO_MODS=1\r\n").unwrap();
    app.reload_files();
    app.page = Page::Settings;
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, "the F10 menu cannot change Frame generation, because user.env"));
    click_in_view(&mut h, "Let the F10 menu change them too");
    assert_eq!(std::fs::read_to_string(&env).unwrap(), "LARP_NO_MODS=1\r\n");
    let own = h.state().app.saves_folder().join("settings.ini");
    assert!(
        std::fs::read_to_string(own)
            .unwrap()
            .contains("frame_generation = 2x\n")
    );
    assert!(!has(&h, "the F10 menu cannot change Frame generation"));
}

#[test]
fn home_advises_series_s_on_a_small_card() {
    const ADVICE: &str = "Series S is recommended for this graphics card";
    let card = |gb: u64| {
        GpuInfo::from_adapters(vec![Adapter {
            name: "Test card".into(),
            vendor: Vendor::Nvidia,
            vram: gb << 30,
            driver: String::new(),
        }])
    };
    let mut app = demo_app("ui-console-advice");
    app.gpu = card(8);
    assert_eq!(app.cfg.profile, ConsoleProfile::SeriesX, "the default");
    // The narrow window puts the choice on a line of its own.
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, ADVICE) && has(&h, "(8 GB)"));
    h.set_size(egui::vec2(760.0, 560.0));
    h.run_steps(3);
    assert!(has(&h, ADVICE));
    assert_eq!(
        h.state().app.cfg.profile,
        ConsoleProfile::SeriesX,
        "it only advises"
    );

    h.state_mut().app.cfg.profile = ConsoleProfile::SeriesS;
    h.run_steps(3);
    assert!(!has(&h, ADVICE), "gone once Series S is chosen");

    h.state_mut().app.cfg.profile = ConsoleProfile::SeriesX;
    h.state_mut().app.gpu = card(16);
    h.run_steps(3);
    assert!(!has(&h, ADVICE), "nothing to say about a larger card");
}

/// A demo with a card of `mib` MiB and LARP `version`.
fn app_with_card(tag: &str, mib: u64, version: &str) -> App {
    let mut app = demo_app(tag);
    app.gpu = GpuInfo::from_adapters(vec![Adapter {
        name: "Test card".into(),
        vendor: Vendor::Nvidia,
        vram: mib << 20,
        driver: String::new(),
    }]);
    std::fs::write(
        app.larp_root().join("BUILD.txt"),
        format!("LarpCity {version} - Windows\r\n"),
    )
    .unwrap();
    app.reload_files();
    app
}

/// After an update Home names the player's own old switches, plays without them on a
/// click, and puts them back.
#[test]
fn home_plays_without_old_switches_and_puts_them_back() {
    let mut app = demo_app("ui-old-switches");
    let env = app.places().env_file;
    let mine = "LARP_GUARD_HOT=0\nLARP_REFLEX=boost\n";
    std::fs::write(&env, mine).unwrap();
    std::fs::write(
        app.larp_root().join("BUILD.txt"),
        "LarpCity v1.4.1 - Windows NVIDIA (UPDATE)\r\n",
    )
    .unwrap();
    app.reload_files();
    let mut h = harness(app, [760.0, 560.0]);
    assert!(has(&h, "1 switch from before LARP v1.4.1") && !has(&h, "LARP_GUARD_HOT = 0"));
    click_in_view(&mut h, "Show them");
    assert!(has(&h, "LARP_GUARD_HOT = 0") && has(&h, "Not counted: folders"));

    click_in_view(&mut h, "Play without them");
    assert_eq!(std::fs::read_to_string(&env).unwrap(), "LARP_REFLEX=boost\n");
    let app = &mut h.state_mut().app;
    assert!(app.running.is_some(), "{:?}", app.notices.last().map(|n| &n.text));
    let end = Instant::now() + Duration::from_secs(30);
    while h.state().app.running.is_some() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
        h.run_steps(1);
    }
    h.run_steps(3);
    assert!(has(&h, "1 switch from your"));
    click_in_view(&mut h, "Put them back");
    assert_eq!(std::fs::read_to_string(&env).unwrap(), mine);
    assert!(!has(&h, "Put them back") && !has(&h, "Play without them"));
}

const PROFILE_OFFER: &str = "The small graphics card profile helps";

#[test]
fn a_card_with_6_gb_is_offered_the_small_card_profile_and_one_click_uses_it() {
    let app = app_with_card("ui-small-card-use", 5_994, "v1.4-rc.4");
    let own = app.saves_folder().join("settings.ini");
    let before = std::fs::read_to_string(&own).unwrap_or_default();
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, PROFILE_OFFER) && has(&h, "has 6 GB of memory"));
    h.set_size(egui::vec2(760.0, 560.0));
    h.run_steps(3);
    assert!(has(&h, PROFILE_OFFER));
    assert_eq!(
        std::fs::read_to_string(&own).unwrap_or_default(),
        before,
        "an offer changes nothing"
    );
    assert_eq!(h.state().app.console_profile(), ConsoleProfile::SeriesX);

    click_in_view(&mut h, "Use the profile");
    h.run_steps(3);
    assert!(std::fs::read_to_string(&own).unwrap().contains("small_card = on"));
    assert!(!has(&h, PROFILE_OFFER));
    let app = &h.state().app;
    assert_eq!(app.console_profile(), ConsoleProfile::SeriesS);
    assert_eq!(app.cfg.profile, ConsoleProfile::SeriesX, "the player's own choice stays");

    // Off again: the console is the player's, and the offer does not come back.
    let small_card =
        larpcity_launcher::core::settings_schema::Setting::by_key("LARP_SMALL_CARD").unwrap();
    h.state_mut().app.set_setting(small_card, Some("0"));
    h.run_steps(3);
    assert_eq!(h.state().app.console_profile(), ConsoleProfile::SeriesX);
    assert!(!has(&h, PROFILE_OFFER));
}

const HELD: &str = "Series X is chosen, but the small graphics card profile is on";

/// A demo with the profile on in `settings.ini`, between other lines of the player's.
fn app_with_profile_on(tag: &str, mib: u64) -> (App, std::path::PathBuf) {
    profile_on_for(tag, mib, larpcity_launcher::core::Os::current())
}

fn profile_on_for(tag: &str, mib: u64, os: larpcity_launcher::core::Os) -> (App, std::path::PathBuf) {
    let mut app = app_with_card(tag, mib, "v1.4");
    app.os = os;
    app.reload_files();
    let own = app.saves_folder().join("settings.ini");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, PROFILE_ON).unwrap();
    app.reload_files();
    (app, own)
}

const PROFILE_ON: &str = "# mine\r\nresolution = 2560x1440\r\nsmall_card = on\r\n\r\nno_such_key = 7\r\ngamma = 2.4\r\n";

#[test]
fn series_x_held_by_the_small_card_profile_is_said_and_one_click_frees_it() {
    let (app, own) = app_with_profile_on("ui-console-held", 16_304);
    let dirs = app.dirs.clone();
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, HELD) && has(&h, "not meant for this graphics card, which has 16 GB"));
    assert!(has(&h, "profile is on in settings.ini,"));
    h.set_size(egui::vec2(760.0, 560.0));
    h.run_steps(3);
    assert!(has(&h, HELD));
    assert_eq!(std::fs::read_to_string(&own).unwrap(), PROFILE_ON, "saying so changes nothing");
    assert_eq!(h.state().app.console_profile(), ConsoleProfile::SeriesS);

    click_in_view(&mut h, "Switch the profile off");
    h.run_steps(3);
    assert!(!has(&h, HELD));
    assert_eq!(
        std::fs::read_to_string(&own).unwrap(),
        PROFILE_ON.replace("small_card = on", "small_card = off"),
        "only that line"
    );
    let app = &h.state().app;
    assert_eq!(app.console_profile(), ConsoleProfile::SeriesX);
    assert!(app.notices.last().unwrap().text.contains("next start is Series X"));
    assert_eq!(app.cfg.profile, ConsoleProfile::SeriesX);
    assert_eq!(Config::load(&dirs).profile, ConsoleProfile::SeriesX);
}

#[test]
fn a_held_console_is_said_only_for_series_x_and_the_card_only_if_it_is_large() {
    for (tag, mib, too_large) in [
        ("ui-console-held-6", 5_994, false),
        ("ui-console-held-8", 7_956, false),
        ("ui-console-held-unknown", 0, false),
        ("ui-console-held-12", 12_010, true),
    ] {
        let (mut app, own) = app_with_profile_on(tag, mib);
        let said = app.console_held().expect("Series X is chosen");
        assert!(said.starts_with(HELD), "{tag}: {said}");
        assert_eq!(said.contains("not meant"), too_large, "{tag}: {said}");
        app.cfg.profile = ConsoleProfile::SeriesS;
        assert_eq!(app.console_held(), None, "{tag}: it starts as the player chose");
        app.cfg.profile = ConsoleProfile::SeriesX;
        std::fs::write(&own, PROFILE_ON.replace("= on", "= off")).unwrap();
        app.reload_files();
        assert_eq!(app.console_held(), None, "{tag}: off");
    }
}

#[test]
fn home_does_not_promise_720p_when_a_variable_sets_the_size() {
    let (mut app, _) = app_with_profile_on("ui-console-held-size", 5_994);
    std::fs::write(app.places().env_file, "LARP_RESOLUTION=1920x1080\n").unwrap();
    app.reload_files();
    let size = larpcity_launcher::core::settings_schema::Setting::by_key("LARP_RESOLUTION").unwrap();
    assert_eq!(app.setting_value(size).as_deref(), Some("1920x1080"));
    let said = app.console_held().unwrap();
    assert!(said.contains("Series S") && !said.contains("1280x720"), "{said}");
}

/// Linux skips this variable in launch.ini. The profile in settings.ini still counts.
#[test]
fn linux_ignores_a_small_card_override_in_launch_ini() {
    let (mut app, own) = profile_on_for("ui-linux-small-card", 16_304, larpcity_launcher::core::Os::Linux);
    let variables = app.places().env_file;
    std::fs::create_dir_all(variables.parent().unwrap()).unwrap();
    std::fs::write(&variables, "LARP_SMALL_CARD=0\nLARP_HDR=1\n").unwrap();
    app.reload_files();
    assert!(app.console_held().unwrap().contains("settings.ini"));
    app.switch_small_card_off();
    assert!(!app.small_card_on());
    assert_ne!(std::fs::read_to_string(own).unwrap(), PROFILE_ON);
    // An explicit edit clears the old variable and leaves unrelated choices alone.
    assert_eq!(std::fs::read_to_string(variables).unwrap(), "LARP_HDR=1\n");
}

/// The press takes the line out of the launcher's variables, which go before the file.
#[test]
fn a_profile_among_the_launchers_variables_is_named_there_and_switched_off() {
    let (mut app, own) = profile_on_for("ui-console-held-variable", 16_304, larpcity_launcher::core::Os::Windows);
    std::fs::write(&own, PROFILE_ON.replace("= on", "= off")).unwrap();
    let variables = app.places().env_file;
    std::fs::write(&variables, "LARP_SMALL_CARD=1\nLARP_HDR=1\n").unwrap();
    app.reload_files();
    let place = variables.file_name().unwrap().to_string_lossy().into_owned();
    let said = app.console_held().expect("the variable goes before the file");
    assert!(said.contains(&format!("profile is on in {place},")), "{said}");
    app.switch_small_card_off();
    assert_eq!(app.console_held(), None);
    assert_eq!(app.console_profile(), ConsoleProfile::SeriesX);
    let left = std::fs::read_to_string(&variables).unwrap();
    assert!(!left.contains("LARP_SMALL_CARD") && left.contains("LARP_HDR=1"), "{left}");
}

#[test]
fn a_late_script_override_prevents_the_press_from_editing_the_file() {
    let (mut app, own) = profile_on_for("ui-profile-late-script", 12_010, larpcity_launcher::core::Os::Windows);
    let text = "small_card = 1.0\nsmall_card = no\n";
    std::fs::write(&own, text).unwrap();
    app.reload_files();
    assert!(app.console_held().is_some());
    let script: Vec<u8> = "\u{feff}$env:LARP_SMALL_CARD = '1'\r\n"
        .encode_utf16().flat_map(u16::to_le_bytes).collect();
    std::fs::write(app.larp_root().join("user.ps1"), script).unwrap();
    app.switch_small_card_off();
    assert!(app.small_card_overruled().is_some());
    assert_eq!(std::fs::read_to_string(&own).unwrap(), text);
}

/// The press would not free it: the script goes before the file.
#[test]
fn a_profile_that_user_ps1_sets_too_has_no_button() {
    let (mut app, own) = profile_on_for("ui-console-held-script", 16_304, larpcity_launcher::core::Os::Windows);
    std::fs::write(app.larp_root().join("user.ps1"), "$env:LARP_SMALL_CARD = '1'\r\n").unwrap();
    app.reload_files();
    let h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, HELD) && has(&h, "Set in user.ps1"));
    assert!(!has(&h, "Switch the profile off"));
    assert_eq!(std::fs::read_to_string(&own).unwrap(), PROFILE_ON);
}

#[test]
fn no_thanks_puts_the_small_card_profile_away_for_good() {
    let app = app_with_card("ui-small-card-no", 4_096, "v1.4");
    let own = app.saves_folder().join("settings.ini");
    let dirs = app.dirs.clone();
    let before = std::fs::read_to_string(&own).unwrap_or_default();
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, PROFILE_OFFER) && has(&h, "has 4 GB of memory"));
    click_in_view(&mut h, "No thanks");
    h.run_steps(3);
    assert!(!has(&h, PROFILE_OFFER));
    assert!(Config::load(&dirs).small_card_declined, "remembered");
    assert_eq!(std::fs::read_to_string(&own).unwrap_or_default(), before);
    assert!(has(&h, "Series S is recommended"), "the plain advice is back");
}

#[test]
fn the_small_card_profile_is_offered_only_where_it_helps_and_exists() {
    for (tag, mib, version, offered) in [
        ("ui-small-card-8", 7_956, "v1.4", false),
        ("ui-small-card-unknown", 0, "v1.4", false),
        ("ui-small-card-old", 5_994, "v1.4-rc.3", false),
        ("ui-small-card-new", 5_994, "v1.4-rc.5", true),
    ] {
        let mut app = app_with_card(tag, mib, version);
        assert_eq!(app.small_card_offer().is_some(), offered, "{tag}");
        app.gpu = GpuInfo::default();
        assert_eq!(app.small_card_offer(), None, "{tag}: no card known");
    }
}

#[test]
fn only_a_new_player_with_a_small_card_starts_as_series_s() {
    let finish = |tag: &str, gb: u64, there: &[&str]| {
        let mut app = demo_app(tag);
        app.gpu = GpuInfo::from_adapters(vec![Adapter {
            name: "Test card".into(),
            vendor: Vendor::Nvidia,
            vram: gb << 30,
            driver: String::new(),
        }]);
        app.cfg.onboarded = false;
        let data = app.places().data;
        let _ = std::fs::remove_dir_all(&data);
        for path in there {
            std::fs::create_dir_all(data.join(path)).unwrap();
        }
        app.finish_onboarding();
        let told = app.notices.iter().any(|n| n.text.contains("Series S was chosen"));
        assert_eq!(told, app.cfg.profile == ConsoleProfile::SeriesS);
        assert_eq!(Config::load(&app.dirs).profile, app.cfg.profile, "saved");
        app.cfg.profile
    };
    let new: &[&[&str]] = &[
        &[],
        &["not a profile"],
        &["0A1B2C3D"],
        &["0A1B2C3D/saves", "0A1B2C3D/storage", "not a profile"],
    ];
    for there in new {
        assert_eq!(finish("ui-new-small", 8, there), ConsoleProfile::SeriesS, "{there:?}");
    }
    for there in [["0A1B2C3D/saves/a save"], ["0A1B2C3D/storage/a file"]] {
        assert_eq!(finish("ui-old-small", 8, &there), ConsoleProfile::SeriesX, "{there:?}");
    }
    assert_eq!(finish("ui-new-large", 16, &[]), ConsoleProfile::SeriesX);
    assert_eq!(finish("ui-new-unknown", 0, &[]), ConsoleProfile::SeriesX);
}

#[test]
fn footer_links_settings_and_mods() {
    let mut h = harness(demo_app("ui-links"), [1400.0, 800.0]);
    h.get_by_label_contains("Support on Ko-fi").click();
    h.run_steps(3);
    h.get_by_label_contains("Website").click();
    h.run_steps(3);
    assert_eq!(
        h.state().app.opened,
        ["https://ko-fi.com/gamingwithhomie", "https://larpcity.xyz/"]
    );

    // About repeats both links and credits the people whose work this builds on.
    h.get_by_label("About").click();
    h.run_steps(3);
    assert_eq!(h.state().app.page, Page::About);
    assert_eq!(h.query_all_by_label_contains("Support on Ko-fi").count(), 2);
    assert!(has(&h, "https://ko-fi.com/gamingwithhomie") && has(&h, "https://larpcity.xyz/"));
    assert!(has(&h, "Hi_Voltag3") && has(&h, "owsware") && has(&h, "No telemetry"));

    // Mods: a switch per mod; screen readers get its state with its name.
    h.state_mut().app.page = Page::Mods;
    h.run_steps(3);
    let switched_on = |h: &H, name: &str| {
        h.get_by_label(name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    assert!(switched_on(&h, "PhotoMode.dll") && !switched_on(&h, "OldTweak.dll"));
    h.get_by_label("PhotoMode.dll").click();
    h.run_steps(3);
    assert!(
        !h.state()
            .app
            .mods
            .iter()
            .find(|m| m.name == "PhotoMode.dll")
            .unwrap()
            .enabled
    );
    if no_mods_is_used(&h) {
        h.get_by_label("Start without any mods").click();
        h.run_steps(3);
        assert_eq!(h.state().app.env.get("LARP_NO_MODS").as_deref(), Some("1"));
    } else {
        assert!(has(&h, "Not used by the Linux build"));
    }

    // Settings: accessibility switches, Discord off, no update address.
    h.state_mut().app.page = Page::Settings;
    h.run_steps(3);
    assert!(!h.state().app.cfg.discord_presence && h.state().app.cfg.update_url.is_empty());
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Reduce motion")
        .click();
    h.run_steps(3);
    assert!(h.state().app.cfg.reduced_motion);
    h.get_by_label("Light").click();
    h.run_steps(3);
    assert_eq!(h.state().app.cfg.theme, Theme::Light);
    // On Linux the experimental switches are ones its start script does not pass
    // on, so they carry that tag instead.
    assert!(
        has(&h, "[Experimental]") || (cfg!(target_os = "linux") && has(&h, "[Not on Linux]")),
        "risky switches are marked in words"
    );
    assert!(
        Config::load(&h.state().app.dirs).reduced_motion,
        "choices are saved at once"
    );
    // What the window does while the game runs: open unless asked otherwise.
    use larpcity_launcher::core::config::WhilePlaying;
    assert_eq!(h.state().app.cfg.while_playing, WhilePlaying::KeepOpen);
    h.get_by_label("Minimise the launcher").click_accesskit();
    h.run_steps(3);
    assert_eq!(
        Config::load(&h.state().app.dirs).while_playing,
        WhilePlaying::Minimise
    );
}

#[test]
fn settings_opens_the_players_own_file() {
    let mut h = harness(demo_app("ui-own-file"), [1400.0, 800.0]);
    h.state_mut().app.page = Page::Settings;
    h.run_steps(3);
    let name = h.state().app.variables_file();
    click_in_view(&mut h, &format!("Open {name}"));
    let opened = h.state().app.opened.clone();
    assert!(opened.len() == 1 && opened[0].ends_with(name), "{opened:?}");
}

/// What LARP's Linux start script does not read is shown switched off, with the
/// reason. The system is a field of the app, so this is checked on any system.
#[test]
fn linux_shows_what_its_start_script_does_not_read() {
    use larpcity_launcher::core::Os;
    use larpcity_launcher::core::settings_schema::Setting;
    let mut app = demo_app("ui-linux");
    app.os = Os::Linux;
    app.reload_files();
    app.page = Page::Mods;
    let mut h = harness(app, [1400.0, 800.0]);
    let disabled = |h: &H, name: &str| {
        let mut named = h.query_all_by_label(name).peekable();
        assert!(named.peek().is_some(), "nothing is named {name:?}");
        named.any(|n| n.accesskit_node().is_disabled())
    };

    // Mods: the switch is there, cannot be used, and says why.
    assert!(has(&h, "Not used by the Linux build of LARP."));
    assert!(disabled(&h, "Start without any mods"));
    assert!(!has(&h, "makes LARP skip all three"));
    h.get_by_label("Start without any mods").click();
    h.run_steps(3);
    assert_eq!(h.state().app.env.get("LARP_NO_MODS"), None);
    assert!(!disabled(&h, "Refresh"));

    // Settings: a switch it does not pass on is marked in words and cannot be
    // changed; one it does pass on is as on Windows.
    h.state_mut().app.page = Page::Settings;
    h.run_steps(3);
    assert!(has(&h, "[Not on Linux]"));
    assert!(disabled(
        &h,
        Setting::by_key("LARP_SAFE_MODE").unwrap().label
    ));
    assert!(!disabled(
        &h,
        Setting::by_key("LARP_UPSCALER").unwrap().label
    ));
    assert!(disabled(&h, "Input preset"));
}

#[test]
fn the_scroll_bar_is_a_named_keyboard_control() {
    use egui::accesskit::Role;
    // A small window with large text: Home has to scroll even with its banner at
    // the lowest.
    let mut app = demo_app("ui-scroll");
    app.cfg.text_scale = 1.5;
    let mut h = harness(app, [1000.0, 600.0]);
    let before = tab_to(&mut h, "Page scroll bar");
    assert!(
        before.iter().any(|n| n.contains("PLAY")),
        "the page comes before its scroll bar: {before:?}"
    );
    assert_eq!(focused(&h).unwrap().0, Role::ScrollBar);
    let value = |h: &H| {
        let node = h
            .root()
            .query_all_by(|n| n.is_focused() && n.role() == Role::ScrollBar)
            .next()
            .expect("the scroll bar keeps keyboard focus");
        let n = node.accesskit_node();
        (n.numeric_value().unwrap(), n.max_numeric_value().unwrap())
    };
    press(&mut h, Key::Home);
    assert_eq!(value(&h).0, 0.0);
    press(&mut h, Key::End);
    let (at, max) = value(&h);
    assert!(
        max > 0.0 && at == max,
        "End goes to the bottom: {at} of {max}"
    );
    press(&mut h, Key::ArrowUp);
    let (at, max) = value(&h);
    assert!(
        at < max,
        "Up scrolls back and focus stays on the bar: {at} of {max}"
    );
    press(&mut h, Key::ArrowDown);
    assert_eq!(value(&h).0, max);
    // The footer follows the page in Tab order.
    press(&mut h, Key::Tab);
    assert!(focused(&h).unwrap().1.contains("Support on Ko-fi"));
}

#[test]
fn focus_rings_are_for_the_keyboard() {
    use larpcity_launcher::ui::theme;
    let mut h = harness(demo_app("ui-focus"), [1400.0, 800.0]);
    assert!(
        !theme::focus_visible(&h.ctx) && focused(&h).is_none(),
        "nothing is ringed at start-up"
    );
    press(&mut h, Key::Tab);
    assert!(theme::focus_visible(&h.ctx) && focused(&h).is_some());
    // A real mouse click on a tab: it works, and it leaves no ring behind.
    // (The first "Mods" is the tab; Home has a shortcut of the same name.)
    let at = h.get_all_by_label("Mods").next().unwrap().rect().center();
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(2);
    }
    assert_eq!(h.state().app.page, Page::Mods);
    assert!(!theme::focus_visible(&h.ctx));
    assert!(
        focused(&h).is_none(),
        "a clicked button does not keep the focus: {:?}",
        focused(&h)
    );
    // The keyboard brings the rings back.
    press(&mut h, Key::Tab);
    assert!(theme::focus_visible(&h.ctx) && focused(&h).is_some());
}

#[test]
fn messages_leave_by_themselves_but_problems_stay() {
    let mut h = harness(demo_app("ui-toasts"), [1400.0, 800.0]);
    {
        let app = &mut h.state_mut().app;
        app.notify(
            NoticeKind::Info,
            "The game closed after less than a minute.",
        );
        app.notify(NoticeKind::Success, "Saved.");
        app.notify(NoticeKind::Error, "Example problem");
    }
    h.run_steps(3);
    assert!(has(&h, "Note:") && has(&h, "Done:") && has(&h, "Problem:"));
    for n in &mut h.state_mut().app.notices {
        n.shown -= Duration::from_secs(30);
    }
    h.run_steps(3);
    assert!(!has(&h, "Note:") && !has(&h, "Done:"), "old notes are gone");
    assert!(has(&h, "Problem:"), "a problem waits for Dismiss");
    assert!(
        h.state()
            .app
            .console
            .snapshot()
            .iter()
            .any(|l| l.contains("less than a minute")),
        "what left is still in the Console"
    );
    h.get_by_label("Dismiss").click();
    h.run_steps(3);
    assert!(!has(&h, "Problem:"));
}

#[test]
fn an_automatic_save_copy_can_be_kept_for_good() {
    use larpcity_launcher::core::savecopies::{self, Job, When};
    use larpcity_launcher::ui::app::SAVES_SECTION;
    let mut app = demo_app("ui-copies");
    app.backup_saves();
    let own = app.backups[0].name.clone();
    let job = Job {
        home: app.dirs.root.clone(),
        data: app.data_dir(),
        profile: larpcity_launcher::demo::PROFILE.into(),
        backups: app.dirs.save_backups(),
        larp_exe: app.larp_root().join("bin/larp.exe"),
        processes: app.processes.clone(),
        when: When::BeforePlay,
        now: 1_766_700_000,
    };
    savecopies::run(&job, &Default::default()).unwrap();
    app.reload_files();
    let copy = app.copies.names[0].clone();
    app.go_to_section(SAVES_SECTION);
    let mut h = harness(app, [1400.0, 800.0]);
    h.run_steps(3);
    assert!(has(&h, "Copy saves by itself") && has(&h, &own) && has(&h, &copy));
    // One button: the player's own backup needs none.
    click_in_view(&mut h, "Keep");
    h.run_steps(2);
    let app = &h.state().app;
    assert!(app.copies.names.is_empty() && app.backups.iter().any(|b| b.name == copy));
}

/// A run that fails says why, by the log of that run, and leads to the zip for a report.
#[test]
fn a_failed_run_says_why_and_offers_the_logs() {
    use larpcity_launcher::core::Os;
    let mut app = demo_app("ui-failed-run");
    let root = app.larp_root();
    // The wait keeps the time of the log clear of the start's, whatever the file
    // system's clock.
    let error = "Error: no replacement shaders: none of these folders exists:";
    let (script, text) = match Os::current() {
        Os::Windows => (
            root.join("series-x.cmd"),
            format!(
                "@echo off\r\nping -n 2 127.0.0.1 >nul\r\necho {error} %~dp0bin\\shader-replace> \"%~dp0logs\\play.log\"\r\nexit /b 1\r\n"
            ),
        ),
        Os::Linux => (
            root.join("linux/run.sh"),
            format!(
                "#!/usr/bin/env bash\nsleep 1\necho '{error} /opt/shader-replace' > '{}'\nexit 1\n",
                app.places().play_log.display()
            ),
        ),
    };
    std::fs::create_dir_all(app.places().play_log.parent().unwrap()).unwrap();
    std::fs::write(script, text).unwrap();
    app.play();
    let mut h = harness(app, [1400.0, 800.0]);
    let wait = |h: &mut H, text: &str| {
        let start = Instant::now();
        while !has(h, text) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "no {text:?}: {:?}",
                h.state().app.notices
            );
            std::thread::sleep(Duration::from_millis(20));
            h.run_steps(1);
        }
    };
    wait(&mut h, "The game ended with code 1.");
    assert!(has(&h, "shader-replace is missing") && has(&h, "FULL zip"));
    let console = h.state().app.console.snapshot();
    assert!(
        console.iter().any(|l| l.contains("shader-replace is missing")),
        "the reason is in the Console too: {console:?}"
    );
    // A new message is measured in its first frame and moved to the corner in the next.
    h.run_steps(3);
    h.get_by_label("Collect logs").click();
    wait(&mut h, "Report written");
}

#[test]
fn find_it_for_me_and_dropped_mods() {
    let home = scratch("ui-find");
    let d = demo::build(&home.join("demo"));
    let dirs = AppDirs {
        root: home.join("first-start"),
    };
    Config {
        larp_root: d.larp_root.to_string_lossy().into_owned(),
        ..Config::default()
    }
    .save(&dirs)
    .unwrap();
    let mut app = App::new(dirs, Net::new(false), GpuInfo::default());
    app.dry_open = true;
    // An empty place first, then the demo's folder, which holds one game.
    app.search_roots = Some(vec![home.join("nothing-here")]);
    let mut h = harness(app, [1400.0, 800.0]);
    h.get_by_label("Find it for me").click();
    h.run_steps(3);
    assert_eq!(h.state().app.onboarding_step, 0);
    assert!(has(&h, "Problem: No game was found"));
    h.state_mut().app.search_roots = Some(vec![d.home.clone()]);
    h.get_by_label("Find it for me").click();
    h.run_steps(3);
    assert_eq!(h.state().app.onboarding_step, 1);
    assert_eq!(
        h.state().app.cfg.game_dir,
        d.game_dir.to_string_lossy().into_owned()
    );
    assert!(has(&h, demo::TITLE));

    // Typing a path says at once whether the manifest is there.
    h.state_mut().app.onboarding_step = 0;
    h.run_steps(3);
    assert!(has(&h, "appxmanifest.xml found"));
    h.state_mut().app.path_input = home.to_string_lossy().into_owned();
    h.run_steps(3);
    assert!(has(&h, "appxmanifest.xml not found here"));

    // Mods page: a file dropped on the window is copied in; another kind is refused.
    {
        let app = &mut h.state_mut().app;
        app.cfg.onboarded = true;
        app.page = Page::Mods;
    }
    h.run_steps(3);
    let dropped = home.join("NewMod.asi");
    std::fs::write(&dropped, b"mod").unwrap();
    std::fs::write(home.join("notes.txt"), b"text").unwrap();
    for file in ["NewMod.asi", "notes.txt"] {
        h.input_mut().dropped_files.push(egui::DroppedFile {
            path: Some(home.join(file)),
            ..Default::default()
        });
    }
    h.run_steps(3);
    assert!(d.larp_root.join("mods").join("NewMod.asi").is_file());
    assert!(!d.larp_root.join("mods").join("notes.txt").exists());
    assert!(has(&h, "NewMod.asi") && has(&h, "Problem:") && has(&h, "Done:"));
    // With no mods the page says so, and says how to add one.
    h.state_mut().app.mods.clear();
    h.run_steps(2);
    assert!(has(&h, "No mods yet") && has(&h, "Drop .dll or .asi files here"));
}

#[test]
fn mods_of_all_three_folders_and_the_script_hook() {
    use egui::accesskit::{Role, Toggled};
    use larpcity_launcher::core::mods::Place;
    let home = scratch("ui-three");
    let d = demo::build(&home.join("demo"));
    let mut cfg = Config::load(&d.dirs);
    cfg.onboarded = true;
    cfg.save(&d.dirs).unwrap();
    let mut app = App::new(d.dirs.clone(), Net::new(false), GpuInfo::default());
    app.dry_open = true;
    // The demo has a stand-in for the mods folder in the player's profile; a mod
    // beside larp.exe is added here.
    std::fs::create_dir_all(d.larp_root.join("bin/mods")).unwrap();
    std::fs::write(d.larp_root.join("bin/mods/BesideExe.asi"), b"mod").unwrap();
    app.reload_files();
    app.page = Page::Mods;
    let mut h = harness(app, [1400.0, 800.0]);

    // Every folder LARP reads is listed, each mod under its own, in LARP's order.
    let listed: Vec<String> = h
        .state()
        .app
        .mods
        .iter()
        .map(|m| format!("{:?} {}", m.place, m.name))
        .collect();
    assert_eq!(
        listed,
        [
            "Larp ExampleTrainer.asi",
            "Larp OldTweak.dll",
            "Larp PhotoMode.dll",
            "Bin BesideExe.asi",
            "Profile MyOwnMod.asi",
            "Profile PhotoMode.dll",
        ]
    );
    let switched_on =
        |h: &H, name: &str| h.get_by_label(name).accesskit_node().toggled() == Some(Toggled::True);
    // Each folder is named as this system writes it.
    let (in_larp, in_bin, in_profile) = (
        Place::Larp.label(),
        Place::Bin.label(),
        Place::Profile.label(),
    );
    let beside_exe = format!("BesideExe.asi in {in_bin}");
    let my_own = format!("MyOwnMod.asi in {in_profile}");
    assert!(switched_on(&h, "PhotoMode.dll"));
    assert!(switched_on(&h, &beside_exe));
    assert!(switched_on(&h, &my_own));
    assert!(switched_on(&h, &format!("PhotoMode.dll in {in_profile}")));
    for place in Place::ALL {
        assert!(
            has(&h, &format!("Open folder {}", place.label())),
            "{place:?} has its heading and its button"
        );
    }
    assert!(
        has(
            &h,
            &format!("Not loaded: {in_larp} has a file of the same name")
        ),
        "a namesake in an earlier folder is said to win"
    );

    // Off works where the file is, in each folder.
    click_in_view(&mut h, &my_own);
    assert!(d.profile_mods.join("MyOwnMod.asi.off").is_file());
    click_in_view(&mut h, &beside_exe);
    assert!(d.larp_root.join("bin/mods/BesideExe.asi.off").is_file());
    click_in_view(&mut h, "PhotoMode.dll");
    assert!(d.larp_root.join("mods/PhotoMode.dll.off").is_file());
    assert!(
        !has(&h, "Not loaded:"),
        "with the first copy off, the profile's copy is the one LARP loads"
    );

    // A dropped file goes to the folder chosen, and never beside a namesake elsewhere.
    assert_eq!(h.state().app.drop_target(), Place::Larp);
    let radio = format!("Add dropped files to {in_profile}");
    h.get_by_role_and_label(Role::RadioButton, &radio)
        .scroll_to_me();
    h.run_steps(24);
    h.get_by_role_and_label(Role::RadioButton, &radio).click();
    h.run_steps(3);
    assert_eq!(h.state().app.cfg.mods_drop, Place::Profile);
    assert_eq!(Config::load(&d.dirs).mods_drop, Place::Profile);
    for file in ["Dropped.asi", "ExampleTrainer.asi"] {
        std::fs::write(home.join(file), b"mod").unwrap();
        h.input_mut().dropped_files.push(egui::DroppedFile {
            path: Some(home.join(file)),
            ..Default::default()
        });
    }
    h.run_steps(3);
    assert!(d.profile_mods.join("Dropped.asi").is_file());
    assert!(!d.larp_root.join("mods/Dropped.asi").exists());
    assert!(!d.profile_mods.join("ExampleTrainer.asi").exists());
    assert!(has(&h, &format!("already in {in_larp}")));
    assert!(has(&h, &format!("Dropped.asi to {in_profile}")));

    // The script hook beside larp.exe has a row of its own and an honest note.
    assert!(has(&h, "Script hook installed in bin\\"));
    assert!(has(&h, "xinput1_4.dll is beside larp.exe") && has(&h, "does not switch it off"));
    // "Start without any mods" is one switch for all three folders: nothing is
    // renamed for it, and the hook is exactly as it was.
    // (LARP's Linux start script does not pass the switch on: there it is shown
    // switched off, with the reason.)
    if no_mods_is_used(&h) {
        click_in_view(&mut h, "Start without any mods");
        assert_eq!(h.state().app.env.get("LARP_NO_MODS").as_deref(), Some("1"));
    } else {
        assert!(has(&h, "Not used by the Linux build"));
    }
    assert!(d.profile_mods.join("Dropped.asi").is_file());
    assert!(d.profile_mods.join("PhotoMode.dll").is_file());
    assert!(d.larp_root.join("mods/ExampleTrainer.asi").is_file());
    assert_eq!(
        std::fs::read(d.larp_root.join("bin/xinput1_4.dll"))
            .unwrap()
            .len(),
        9_000
    );
    assert!(d.larp_root.join("bin/plugins/ExamplePlugin.asi").is_file());
    assert!(d.larp_root.join("bin/scripts/example.luau").is_file());
    assert!(has(&h, "Script hook installed in bin\\"));
}

#[test]
fn browse_mods_links_each_have_a_name() {
    use egui::accesskit::Role;
    use larpcity_launcher::core::catalog;
    let mut h = harness(demo_app("ui-browse"), [1400.0, 800.0]);
    h.state_mut().app.page = Page::Mods;
    h.run_steps(3);
    assert!(
        !has(&h, "Open page"),
        "the links are on the tab of their own"
    );
    h.get_by_label("Browse mods").click();
    h.run_steps(3);

    let list = catalog::built_in();
    assert!(list.mods.len() >= 30 && list.problems().is_empty());
    let (mut links, mut unnamed) = (Vec::new(), Vec::new());
    for node in h.root().query_all_by(|_| true) {
        let n = node.accesskit_node();
        let name = n.label().unwrap_or_default().to_string();
        if n.role() == Role::Button {
            if name.trim().is_empty() {
                unnamed.push(format!("{:?}", n.role()));
            }
            if name.starts_with("Open page") {
                links.push(name);
            }
        }
    }
    assert!(unnamed.is_empty(), "{unnamed:?}");
    // One button an entry, and each says which mod's page it opens.
    let mut expected: Vec<String> = list
        .mods
        .iter()
        .map(|m| format!("Open page: {}", m.name))
        .collect();
    links.sort();
    expected.sort();
    assert_eq!(links, expected);

    // Every category and entry is on the page in its own words.
    for (category, entries) in list.by_category() {
        assert!(has(&h, &category.to_uppercase()), "{category}");
        for m in entries {
            assert!(has(&h, &m.about), "{}", m.name);
            assert!(has(&h, &format!("by {}", m.author)), "{}", m.name);
            assert!(has(&h, &format!("Licence: {}.", m.licence)), "{}", m.name);
        }
    }
    assert!(has(&h, "does not download, install or check"));
    assert!(has(&h, "-Menu None") && has(&h, "For single-player use."));

    // A button hands the author's page to the browser, and that is all it does.
    click_in_view(&mut h, "Open page: Kerosene");
    click_in_view(&mut h, "Open page: x3GPS");
    assert_eq!(
        h.state().app.opened,
        [
            "https://github.com/ACDevkit/Kerosene",
            "https://github.com/Alexr03/x3GPS"
        ]
    );
    // By keyboard as well.
    tab_to(&mut h, "Open page: ViceHook");
    press(&mut h, Key::Enter);
    assert_eq!(
        h.state().app.opened.last().map(String::as_str),
        Some("https://github.com/0x000NULL/vicehook")
    );
    assert_eq!(h.state().app.opened.len(), 3);

    // Back to what is installed; the search box reaches the list too.
    click_in_view(&mut h, "Installed mods");
    assert!(has(&h, "Open mods folder") && !has(&h, "Open page"));
    h.state_mut()
        .app
        .run_action(larpcity_launcher::ui::app::Action::BrowseMods);
    h.run_steps(3);
    assert!(has(&h, "Open page: Kerosene"));
}

/// Off until the player turns them on; where they can't be used Settings says why and offers
/// no change of the account.
#[test]
fn large_memory_pages_are_the_players_choice_and_offered_only_where_they_work() {
    use larpcity_launcher::core::Os;
    use larpcity_launcher::core::inifile::{Dialect, KeyValueFile};
    use larpcity_launcher::core::large_pages::{LargePageStatus as Status, Outcome};
    const GIVE: &str = "Give this account the right";
    const TAKE: &str = "Take the right from this account";
    let mut app = demo_app("ui-large-pages");
    app.os = Os::Windows;
    // The demo's own file is that of the system the test runs on; Linux' takes `LARP_*` only.
    app.env = KeyValueFile::parse("", Dialect::Env);
    app.page = Page::Settings;
    app.sys.ram_mb = 32_694;
    assert!(!app.cfg.large_pages);
    let mut h = harness(app, [1400.0, 2400.0]);
    let set = |h: &mut H, status, ram_mb| {
        h.state_mut().app.large_pages.status = status;
        h.state_mut().app.sys.ram_mb = ram_mb;
        h.run_steps(3);
        (has(h, GIVE), has(h, TAKE))
    };
    assert_eq!(set(&mut h, Status::NeedsPrivilege, 32_694), (true, false));
    // Never a prompt for a made-up player.
    click_in_view(&mut h, GIVE);
    assert!(!h.state().app.large_pages.pending);

    assert_eq!(set(&mut h, Status::NeedsPrivilege, 16_310), (false, false));
    assert!(has(&h, "This PC has 16 GB of memory"));
    assert_eq!(set(&mut h, Status::AdministratorAccount, 32_694), (false, false));
    assert!(has(&h, "This Windows account is an administrator"));
    assert_eq!(set(&mut h, Status::Unknown, 32_694), (false, false));

    // The right alone changes nothing for the game.
    assert_eq!(set(&mut h, Status::Available, 32_694), (false, true));
    assert!(!h.state().app.uses_large_pages());
    click_in_view(&mut h, "Use large memory pages");
    assert!(h.state().app.cfg.large_pages && h.state().app.uses_large_pages());
    // The player's own word decides, in user.env or in the environment.
    const NAME: &str = "MIMALLOC_ALLOW_LARGE_OS_PAGES";
    h.state_mut().app.env.set(NAME, "0");
    assert!(!h.state().app.uses_large_pages());
    h.state_mut().app.env.remove(NAME);
    assert!(h.state().app.uses_large_pages());
    let user = h.state().app.user.clone();
    h.state_mut().app.user = user.clone().with(NAME, "0");
    // A right the account has can be taken back here too.
    assert_eq!(set(&mut h, Status::Available, 32_694), (false, true));
    assert!(has(&h, "set to \"0\" by hand") && !h.state().app.uses_large_pages());
    h.state_mut().app.user = user;
    // Less memory turns them off as well.
    assert_eq!(set(&mut h, Status::Available, 16_310), (false, true));
    assert!(!h.state().app.uses_large_pages());

    // Taken back: off at once, though Windows says so only after the next sign-in.
    set(&mut h, Status::Available, 32_694);
    h.state_mut().app.large_pages_changed(Ok(Outcome::Removed));
    assert_eq!(set(&mut h, Status::Available, 32_694), (false, false));
    assert!(!h.state().app.cfg.large_pages && !h.state().app.uses_large_pages());
    // Given: on from the next sign-in, when the launcher's own token has it.
    h.state_mut().app.large_pages_changed(Ok(Outcome::Granted));
    assert_eq!(set(&mut h, Status::NeedsPrivilege, 32_694), (false, false));
    assert!(has(&h, "On from your next sign-in to Windows."));
    assert!(h.state().app.cfg.large_pages && !h.state().app.uses_large_pages());
    // An error or a dismissed prompt changes nothing.
    for result in [Ok(Outcome::Canceled), Ok(Outcome::FromAGroup), Err("Access denied".to_owned())] {
        h.state_mut().app.large_pages_changed(result);
        assert!(h.state().app.cfg.large_pages);
    }
}

#[test]
fn the_shader_heap_is_told_with_the_command_for_the_card() {
    use larpcity_launcher::core::Os;
    use larpcity_launcher::core::shaderheap::{Profile, ShaderHeap};
    use larpcity_launcher::ui::app::shader_heap::Look;
    let card = |vendor| {
        GpuInfo::from_adapters(vec![Adapter {
            name: "Example 8 GB".into(),
            vendor,
            vram: 8188 << 20,
            driver: "1.0".into(),
        }])
    };
    const NOTE: &str = "the NVIDIA shader heap is too small";
    let mut app = demo_app("ui-shader-heap");
    app.os = Os::Windows;
    app.gpu = card(Vendor::Nvidia);
    let exe = app.larp_exe();
    let is = |mb| {
        Ok(ShaderHeap {
            mb,
            profile: Profile::Larp,
        })
    };
    app.shader_heap_read(exe.with_file_name("another.exe"), 1, is(None));
    assert!(app.shader_heap_line().is_none(), "the answer for another folder");
    app.shader_heap = Some(Look::pending(exe.clone(), 1));
    app.shader_heap_read(exe.clone(), 0, is(Some(2048)));
    assert!(app.shader_heap_pending(), "old response cannot answer the current query");
    app.shader_heap_read(exe.clone(), 1, is(None));
    let old_root = app.cfg.larp_root.clone();
    app.cfg.larp_root = app.larp_root().join("uninstalled").to_string_lossy().into_owned();
    assert!(app.shader_heap_line().is_none() && app.shader_heap_to_set().is_none() && !app.shader_heap_too_small());
    app.cfg.larp_root = old_root;

    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, NOTE));
    h.get_by_label("Show how to set it").click();
    h.run_steps(30);
    assert_eq!(h.state().app.page, Page::Settings);
    assert!(has(&h, "Not set for larp.exe") && has(&h, "(8 GB): 1024 MiB"));
    assert!(has(&h, "larp.exe nv-profile --mb 1024"));
    click_in_view(&mut h, "Copy the command");
    assert!(has(&h, "Command copied."));

    // Set: said, with nothing left to copy, and Home is quiet.
    h.state_mut().app.shader_heap = Some(Look::pending(exe.clone(), 2));
    h.state_mut().app.shader_heap_read(exe.clone(), 2, is(Some(1024)));
    h.run_steps(3);
    assert!(has(&h, "Set to 1024 MiB for larp.exe."));
    assert!(!has(&h, "Copy the command") && !has(&h, "--mb"));
    h.state_mut().app.page = Page::Home;
    h.run_steps(3);
    assert!(!has(&h, NOTE));

    // Neither another maker's card nor Linux has this setting.
    let app = &mut h.state_mut().app;
    app.shader_heap = Some(Look::pending(exe.clone(), 3));
    app.shader_heap_read(exe, 3, is(None));
    app.gpu = card(Vendor::Amd);
    assert!(app.shader_heap_line().is_none() && !app.shader_heap_too_small());
    app.gpu = card(Vendor::Nvidia);
    assert!(app.shader_heap_line().is_some());
    app.os = Os::Linux;
    assert!(app.shader_heap_line().is_none() && !app.shader_heap_too_small());
}

/// With two cards the size is for the one with more memory, and the game may run on the
/// other: the line says which card it speaks of.
#[test]
fn the_shader_heap_names_its_card_where_there_are_two() {
    use larpcity_launcher::core::Os;
    use larpcity_launcher::core::shaderheap::{Profile, ShaderHeap};
    use larpcity_launcher::ui::app::shader_heap::Look;
    let card = |name: &str, mb: u64| Adapter {
        name: name.into(),
        vendor: Vendor::Nvidia,
        vram: mb << 20,
        driver: "1.0".into(),
    };
    let (small, large) = (card("Example Card A", 8188), card("Example Card B", 16_376));
    for cards in [vec![small.clone(), large.clone()], vec![large, small]] {
        let mut app = demo_app("ui-shader-heap-two");
        app.os = Os::Windows;
        app.gpu = GpuInfo::from_adapters(cards);
        let exe = app.larp_exe();
        for (request, answer) in [
            (1, Ok(ShaderHeap { mb: None, profile: Profile::Larp })),
            (2, Err("The driver did not answer.".to_owned())),
        ] {
            app.shader_heap = Some(Look::pending(exe.clone(), request));
            app.shader_heap_read(exe.clone(), request, answer);
            let line = app.shader_heap_line().unwrap();
            assert!(line.ends_with("Recommended for Example Card B (16 GB): 2048 MiB."), "{line}");
            assert!(!line.contains("Example Card A"), "{line}");
        }
    }
}

#[test]
fn home_offers_an_old_shader_cache_until_told_no() {
    let mut app = demo_app("ui-old-cache");
    let old = app.larp_root().with_file_name("Larp rc.1");
    for (rel, text) in [
        ("bin/larp.exe", "never run"),
        ("linux/run.sh", "never run"),
        ("BUILD.txt", "LarpCity v1.4-rc.1 - fixture\r\n"),
        ("cache/shaders/ab/cdef", "shader"),
        ("cache/pipelines/drawn-pipelines.txt", "0123456789abcdef0123456789abcdef\n"),
    ] {
        std::fs::create_dir_all(old.join(rel).parent().unwrap()).unwrap();
        std::fs::write(old.join(rel), text).unwrap();
    }
    let until = Instant::now() + Duration::from_secs(60);
    while app.carry.offer.is_none() {
        assert!(Instant::now() < until, "the old folder was not found");
        app.poll();
        std::thread::sleep(Duration::from_millis(10));
    }
    let dirs = app.dirs.clone();
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, "shader cache of v1.4-rc.1 in"));
    tab_to(&mut h, "Copy the old shader cache");
    press(&mut h, Key::Enter);
    let until = Instant::now() + Duration::from_secs(60);
    while h.state().app.confirm.is_none() {
        // (A drive with under 1 GB to spare says so in a notice, and there is no question then.)
        let told: Vec<_> = h
            .state()
            .app
            .notices
            .iter()
            .filter(|n| matches!(n.kind, larpcity_launcher::ui::app::NoticeKind::Error))
            .map(|n| &n.text)
            .collect();
        assert!(told.is_empty() && Instant::now() < until, "the size was not counted: {told:?}");
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(1);
    }
    h.run_steps(3);
    assert!(has(&h, "Copy this shader cache?") && has(&h, "The old folder is only read"));
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().app.task.is_none());

    click_in_view(&mut h, "No thanks");
    assert!(!has(&h, "Copy the old shader cache"));
    let root = h.state().app.larp_root();
    assert_eq!(
        Config::load(&dirs).cache_offer_declined,
        root.to_string_lossy()
    );
    // Settings still has it.
    h.state_mut().app.page = Page::Settings;
    h.run_steps(3);
    assert!(has(&h, "Copy an old shader cache"));
}

#[test]
fn settings_says_what_the_folders_take_and_asks_before_clearing() {
    use larpcity_launcher::core::disk::{Leftovers, Line, Size, Usage};
    use larpcity_launcher::core::driverstore::{Driver, Store};
    use larpcity_launcher::ui::app::{Confirm, FOLDERS_SECTION};
    let mut app = demo_app("ui-disk");
    app.go_to_section(FOLDERS_SECTION);
    let mut h = harness(app, [1400.0, 800.0]);
    let start = Instant::now();
    while h.state().app.disk.usage.is_none() {
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(20));
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(has(&h, "Compiled shaders: ") && has(&h, "Nothing is left over"));
    assert!(!has(&h, "of leftovers…"), "nothing to clear, so no button for it");
    assert!(!has(&h, "Empty the graphics driver's store…"));
    h.state_mut().app.disk.usage = Some(Usage {
        lines: vec![Line {
            name: "Compiled shaders",
            size: Size { bytes: 9 << 30, at_least: true },
        }],
        leftovers: Leftovers { folders: 2, bytes: 6 << 30, ..Default::default() },
        stores: vec![Store {
            driver: Driver::Nvidia { only_ours: false },
            dir: "C:/driver".into(),
            bytes: 13 << 30,
        }],
    });
    h.run_steps(3);
    assert!(has(&h, "Compiled shaders: at least 9.0 GB"));
    click_in_view(&mut h, "Clear 6.0 GB of leftovers…");
    assert!(matches!(h.state().app.confirm, Some(Confirm::ClearLeftovers(_))));
    assert!(has(&h, "its next start takes longer") && has(&h, "Saves, settings and the shaders in use stay"));
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().app.confirm.is_none() && h.state().app.task.is_none());
    assert!(has(&h, "Kept by the NVIDIA driver for all games: 13.0 GB"));
    click_in_view(&mut h, "Empty the graphics driver's store…");
    assert!(matches!(h.state().app.confirm, Some(Confirm::EmptyDriverStores(_))));
    assert!(has(&h, "13.0 GB in C:/driver") && has(&h, "of LARP and of every other game takes longer"));
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().app.confirm.is_none() && h.state().app.task.is_none());
}

#[test]
fn home_fits_its_row_at_every_size() {
    for (size, scale) in [
        ([1400.0, 800.0], 1.0),
        ([1280.0, 720.0], 1.0),
        ([1024.0, 640.0], 1.0),
        ([1400.0, 800.0], 1.5),
        ([1024.0, 640.0], 1.5),
    ] {
        let mut app = demo_app(&format!("ui-fit-{}-{}", size[0], scale * 100.0));
        app.cfg.text_scale = scale;
        let mut h = harness(app, size);
        h.run_steps(3);
        // Nodes report physical pixels; the window is measured in points.
        let window = h.ctx.content_rect() * h.ctx.pixels_per_point();
        // Nothing interactive on Home or Settings hangs out of the window sideways.
        for page in [Page::Home, Page::Settings] {
            h.state_mut().app.page = page;
            h.run_steps(3);
            for node in h.root().query_all_by(|n| {
                matches!(
                    n.role(),
                    egui::accesskit::Role::Button
                        | egui::accesskit::Role::ComboBox
                        | egui::accesskit::Role::CheckBox
                        | egui::accesskit::Role::TextInput
                )
            }) {
                let r = node.rect();
                assert!(
                    r.left() >= window.left() - 1.0 && r.right() <= window.right() + 1.0,
                    "{page:?} at {size:?} x {scale}: {:?} spans {:.0}..{:.0} of {:.0}",
                    node.accesskit_node().label(),
                    r.left(),
                    r.right(),
                    window.right()
                );
            }
        }
        h.state_mut().app.page = Page::Home;
        h.run_steps(4);
        assert!(has(&h, "View all"), "the strip links to the full list");
        // At the usual text size the banner gives way, so the achievements row is whole
        // above the footer without scrolling.
        if scale == 1.0 {
            let footer = h
                .get_all_by_label_contains("Support on Ko-fi")
                .next()
                .unwrap()
                .rect()
                .top();
            let card = h
                .get_all_by_label_contains("Achievement 1")
                .map(|n| n.rect().bottom())
                .fold(0.0, f32::max);
            assert!(
                card > 0.0 && card < footer,
                "at {size:?} the achievements row ends at {card:.0}, the footer starts at {footer:.0}"
            );
        }
    }
}

#[test]
fn home_asks_about_the_larp_folder_the_launcher_sits_in() {
    let mut app = demo_app("ui-own-folder");
    let new = app.dirs.root.join("New").join("Larp");
    for marker in ["bin/larp.exe", "linux/run.sh"] {
        std::fs::create_dir_all(new.join(marker).parent().unwrap()).unwrap();
        std::fs::write(new.join(marker), "placeholder").unwrap();
    }
    std::fs::write(new.join("BUILD.txt"), "LarpCity v1.5 - Windows NVIDIA\r\n").unwrap();
    app.own_folder.root = Some(new.clone());
    app.reload_files();
    let used = app.larp_root();
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, "this launcher came with LARP v1.5"));
    assert!(has(&h, "PLAY starts LARP v1.4-rc.2"));
    h.get_by_label("Keep the folder in use").click();
    h.run_steps(3);
    assert_eq!(h.state().app.larp_root(), used);
    assert!(!has(&h, "this launcher came with"));

    h.state_mut().app.cfg.own_folder_declined.clear();
    h.state_mut().app.reload_files();
    h.run_steps(3);
    h.get_by_label("Use the launcher's folder").click();
    h.run_steps(3);
    assert_eq!(h.state().app.larp_root(), new);
    assert!(!has(&h, "this launcher came with"));
}

#[test]
fn damaged_game_files_are_named_with_what_to_do() {
    let mut app = demo_app("ui-check-files");
    let game = app.game.as_ref().unwrap().dir.clone();
    // The open part of a header (see the larp-archives crate) and a filling.
    let mut good = vec![0x5a_u8; 0x2000];
    good[..4].copy_from_slice(b"9FPR");
    good[4..8].copy_from_slice(&0x1000_u32.to_le_bytes());
    good[8..12].copy_from_slice(&0x800_u32.to_le_bytes());
    good[0x24..0x28].copy_from_slice(&1_u32.to_le_bytes());
    good[0x2c] = 1;
    for name in larp_archives::REQUIRED {
        let path = game.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, &good).unwrap();
    }
    let cut_off = larp_archives::REQUIRED[1];
    std::fs::write(game.join(cut_off), &good[..0x1801]).unwrap();
    app.page = Page::Settings;
    let mut h = harness(app, [1400.0, 800.0]);

    let check = |h: &mut H| {
        click_in_view(h, "Check game files");
        let until = Instant::now() + Duration::from_secs(60);
        while h.state().app.checked.is_none() {
            assert!(Instant::now() < until, "the check did not end");
            std::thread::sleep(Duration::from_millis(10));
            h.run_steps(1);
        }
        h.run_steps(3);
        assert!(h.state().app.task.is_none());
    };
    check(&mut h);
    assert!(has(&h, &format!("Problem: {cut_off}: ")));
    assert!(has(&h, larp_archives::ADVICE));
    assert!(!has(&h, &format!("Problem: {}: ", larp_archives::REQUIRED[0])));
    let notice = h.state().app.notices.last().unwrap().clone();
    assert_eq!(notice.kind, NoticeKind::Error);

    // Copied again: the next check is clean, and says what it cannot see.
    std::fs::write(game.join(cut_off), &good).unwrap();
    check(&mut h);
    assert!(has(&h, "no damage found") && has(&h, larp_archives::LIMITS));
    assert!(!has(&h, larp_archives::ADVICE));

    // A result belongs to its folder.
    h.state_mut().app.game.as_mut().unwrap().dir = game.join("elsewhere");
    h.run_steps(3);
    assert!(!has(&h, larp_archives::LIMITS));
}

#[test]
fn settings_links_mark_the_section_in_view() {
    use egui::accesskit::{Role, Toggled};
    let mut h = harness(demo_app("ui-sections"), [1400.0, 800.0]);
    h.state_mut().app.page = Page::Settings;
    h.run_steps(3);
    let marked = |h: &H, name: &str| {
        h.get_by_role_and_label(Role::Button, name)
            .accesskit_node()
            .toggled()
            == Some(Toggled::True)
    };
    assert!(marked(&h, "Look") && !marked(&h, "Display"));
    // A link scrolls to its section and takes the mark.
    h.get_by_role_and_label(Role::Button, "Display").click();
    h.run_steps(40);
    assert!(marked(&h, "Display") && !marked(&h, "Look"));
    // Without the choice, the place on the page says the same.
    h.state_mut().app.section_pick = None;
    h.run_steps(3);
    assert_eq!(h.state().app.section_in_view, Some("Display"));
    // A short section at the end cannot reach the top; chosen by its link it is marked.
    h.get_by_role_and_label(Role::Button, "Sources").click();
    h.run_steps(40);
    assert!(marked(&h, "Sources") && !marked(&h, "Display"));
}

#[test]
fn the_website_is_the_only_community_link_and_no_field_waits_for_another() {
    // What the launcher does not know leaves no empty button, field or section.
    let mut h = harness(demo_app("ui-community"), [1400.0, 800.0]);
    for page in [Page::Home, Page::About, Page::Settings] {
        h.state_mut().app.page = page;
        h.run_steps(3);
        assert!(has(&h, "Website"), "{page:?}");
        for gone in ["Fluxer", "Discord", "Update check address", "launcher updates"] {
            assert!(!has(&h, gone), "{gone} on {page:?}");
        }
    }
    let links = |app: &App| {
        let found = app.search_entries().into_iter();
        found.filter(|e| e.hint == "Link").map(|e| e.title).collect::<Vec<_>>()
    };
    assert_eq!(links(&h.state().app), ["Support on Ko-fi", "Website"]);
    drop(h);

    // Whoever has set an ID or an address keeps the place to change it.
    let d = demo::build(&scratch("ui-community-own").join("demo"));
    let mut cfg = Config::load(&d.dirs);
    cfg.onboarded = true;
    cfg.discord_client_id = "123456789012345678".into();
    cfg.update_url = "https://example.org/launcher.json".into();
    cfg.save(&d.dirs).unwrap();
    let mut app = App::new(d.dirs, Net::new(false), GpuInfo::default());
    app.dry_open = true;
    app.page = Page::Settings;
    let h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, "Discord application ID") && has(&h, "Update check address"));
}

#[test]
fn home_says_that_a_newer_version_is_there_and_leads_to_it() {
    let mut app = demo_app("ui-newer");
    // The demo has v1.4-rc.2 for NVIDIA, the newest of its list.
    app.cfg.gpu_override = "nvidia".into();
    if cfg!(target_os = "linux") {
        std::fs::write(app.larp_root().join("BUILD.txt"), "LarpCity v1.4-rc.2 - Linux/Proton (FULL)\n").unwrap();
    }
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(!has(&h, "is available"));
    let mut next = h.state().app.releases.clone().unwrap().releases[0].clone();
    next.tag = "v1.4-rc.3".into();
    h.state_mut().app.releases.as_mut().unwrap().releases.insert(0, next);
    h.run_steps(3);
    assert!(has(&h, "Note: LARP v1.4-rc.3 is available."));
    // On a PC with another card the NVIDIA build has no successor to speak of.
    if cfg!(windows) {
        h.state_mut().app.cfg.gpu_override = "arc".into();
        h.run_steps(3);
        assert!(!has(&h, "is available"));
        h.state_mut().app.cfg.gpu_override = "nvidia".into();
        h.run_steps(3);
    }
    h.get_by_label("See the new version").click();
    h.run_steps(3);
    let app = &h.state().app;
    assert_eq!(app.page, Page::Versions);
    assert!(app.task.is_none(), "nothing is installed without a click there");
    assert!(app.opened.is_empty());
}

/// The save sync by keyboard and by its words: off, on, and the choice between two
/// versions, which names both PCs and keeps the one not chosen.
#[test]
fn the_save_sync_section_and_its_question() {
    use larpcity_launcher::core::savesync::{Question, Side, decide::Why};
    use larpcity_launcher::ui::app::SYNC_SECTION;
    use larpcity_launcher::ui::app::sync::Dialog;
    let app = demo_app("ui-sync");
    let shared = scratch("ui-sync-folder");
    let mut h = harness(app, [1400.0, 800.0]);
    h.state_mut().app.go_to_section(SYNC_SECTION);
    h.run_steps(24);
    assert!(!h.state().app.sync_on() && !has(&h, "Sync now"));
    // A path that is no whole path is refused in words.
    h.state_mut().app.sync.folder_input = "OneDrive".into();
    click_in_view(&mut h, "Use this folder");
    assert!(!h.state().app.sync_on() && has(&h, "Type the whole path"));
    h.state_mut().app.sync.folder_input = shared.to_string_lossy().into_owned();
    click_in_view(&mut h, "Use this folder");
    assert!(h.state().app.sync_on());
    let start = Instant::now();
    while h.state().app.sync.busy() {
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(20));
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(has(&h, "with the saves from this PC"), "{:?}", h.state().app.sync.status);
    assert!(has(&h, "Sync now"));

    let side = |id: Option<&str>, pc_name: &str| Side {
        id: id.map(str::to_owned),
        pc_name: pc_name.into(),
        unix: 1_797_960_300,
        files: 41,
        bytes: 3_460_000,
    };
    let ask = |h: &mut H, starting| {
        let sync = &mut h.state_mut().app.sync;
        sync.question = Some(Question::sample(
            Why::Both,
            vec![side(None, "DESK"), side(Some("x"), "LAPTOP")],
        ));
        sync.dialog = Some(Dialog::Choose { starting });
        h.run_steps(3);
    };
    ask(&mut h, true);
    for text in ["This PC (DESK)", "LAPTOP", "41 files", "kept as a backup"] {
        assert!(has(&h, text), "{text}");
    }
    tab_to(&mut h, "Use the saves of LAPTOP");
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0));
    let last = h.get_by_label("Decide later and start with this PC's saves").rect();
    assert!(window.contains_rect(last), "{last:?}");
    // Esc chooses nothing and starts nothing; the question can be opened again.
    press(&mut h, Key::Escape);
    let app = &h.state().app;
    assert!(app.sync.dialog.is_none() && app.sync.question.is_some() && app.running.is_none());
    click_in_view(&mut h, "Choose the saves…");
    assert!(has(&h, "Which saves do you want to go on with?"));
    h.get_by_label("Decide later").click();
    h.run_steps(3);
    assert!(h.state().app.sync.dialog.is_none() && h.state().app.running.is_none());

    h.state_mut().app.sync.dialog = Some(Dialog::Arriving("the saves LAPTOP sent".into()));
    h.run_steps(3);
    assert!(has(&h, "have not fully arrived") && has(&h, "Start with this PC's saves"));
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().app.running.is_none());
    // The smallest window at the largest text has this much room: every answer can
    // still be reached, by keyboard and by pointer.
    let room = egui::vec2(430.0, 280.0);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, room);
    let mut h = harness(demo_app("ui-sync-small"), [room.x, room.y]);
    ask(&mut h, false);
    for answer in ["Use the saves of This PC (DESK)", "Use the saves of LAPTOP", "Decide later"] {
        tab_to(&mut h, answer);
        h.run_steps(24);
        let at = h.get_by_label(answer).rect();
        assert!(window.contains_rect(at), "{answer}: {at:?}");
    }
    h.get_by_label("Decide later").click();
    h.run_steps(3);
    assert!(h.state().app.sync.dialog.is_none());
}

/// The question about half replaced saves, also in the smallest window at the largest text.
#[test]
fn half_replaced_saves_are_asked_about_in_words() {
    use larpcity_launcher::core::saves::Before;
    let room = egui::vec2(430.0, 280.0);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, room);
    let mut h = harness(demo_app("ui-half-saves"), [room.x, room.y]);
    let backup = Before::Backup("saves-1-before-sync.zip".into());
    for (before, says, answer) in [
        (backup, "saves-1-before-sync.zip", Some("Restore the backup and play")),
        (Before::Nothing, "There were no saves before", Some("Set them aside")),
        (Before::Lost, "was not found", None),
    ] {
        h.state_mut().app.unfinished = Some(before);
        h.run_steps(3);
        assert!(has(&h, "only half replaced") && has(&h, says), "{says}");
        for button in ["Cancel", "Play with what is there"].into_iter().chain(answer) {
            tab_to(&mut h, button);
            h.run_steps(24);
            let at = h.get_by_label(button).rect();
            assert!(window.contains_rect(at), "{button}: {at:?}");
        }
        // Esc chooses nothing and starts nothing.
        press(&mut h, Key::Escape);
        assert!(h.state().app.unfinished.is_none() && h.state().app.running.is_none());
    }
}

/// The whole way by its controls, in a low window: the buttons of the review stay in
/// reach whatever the list needs.
#[test]
fn the_recommended_settings_are_reviewed_before_they_are_set() {
    let mut app = demo_app("ui-recommended");
    app.gpu = GpuInfo::from_adapters(vec![Adapter {
        name: "NVIDIA GeForce RTX 3070".into(),
        vendor: Vendor::Nvidia,
        vram: 8 << 30,
        driver: String::new(),
    }]);
    app.page = Page::Settings;
    let mut h = harness(app, [900.0, 520.0]);
    assert!(h.query_by_label("Put my settings back").is_none());
    click_in_view(&mut h, "Use recommended settings");
    assert!(has(&h, "Recommended settings for this PC") && has(&h, "Console: Series S"));
    assert!(has(&h, "Now: Series X."));
    let window = h.ctx.content_rect();
    for button in ["Cancel", "Set these"] {
        assert!(window.contains_rect(h.get_by_label(button).rect()), "{button}");
    }
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().app.recommended.is_none());
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesX);

    click_in_view(&mut h, "Use recommended settings");
    // Not ticked by itself, because the demo folder has saves.
    click_in_view(&mut h, "Console: Series S");
    h.get_by_label("Set these").click();
    h.run_steps(3);
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesS);
    click_in_view(&mut h, "Put my settings back");
    // The demo folder has saves, so the console does not go back unasked.
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesS);
    h.get_by_label("Put all back").click();
    h.run_steps(3);
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesX);
    assert!(h.query_by_label("Put my settings back").is_none());
}

#[test]
fn small_high_dpi_home_scrolls_and_reaches_play_by_keyboard() {
    // 1366x768 at 150% DPI with a 48 logical-pt Win11 taskbar -> 910x464 native logical points.
    for scale in [1.0, 1.5, 2.0] {
        // Case 1: Installed game with an extra offer above PLAY so PLAY starts lower / below fold.
        let mut app = demo_app(&format!("ui-small-dpi-play-{}", scale * 100.0));
        app.cfg.text_scale = scale;
        let new = app.dirs.root.join("New").join("Larp");
        for marker in ["bin/larp.exe", "linux/run.sh"] {
            std::fs::create_dir_all(new.join(marker).parent().unwrap()).unwrap();
            std::fs::write(new.join(marker), "placeholder").unwrap();
        }
        std::fs::write(new.join("BUILD.txt"), "LarpCity v1.5 - Windows NVIDIA\r\n").unwrap();
        app.own_folder.root = Some(new);
        app.reload_files();
        let mut h = harness(app, [910.0, 464.0]);
        let ppp = h.ctx.pixels_per_point();
        let window = h.ctx.content_rect() * ppp;
        let top_bar_bottom = h
            .get_all_by_label("Home")
            .next()
            .unwrap()
            .rect()
            .bottom();
        let footer_top = h
            .get_all_by_label_contains("Support on Ko-fi")
            .next()
            .unwrap()
            .rect()
            .top();

        // Tab reaches PLAY and scrolls it cleanly into the visible band between top bar and footer.
        tab_to(&mut h, "PLAY");
        h.run_steps(24);
        let play_rect = h
            .get_by_role_and_label(egui::accesskit::Role::Button, "▶  PLAY")
            .rect();
        assert!(
            play_rect.top() >= top_bar_bottom - 1.0
                && play_rect.bottom() <= footer_top + 1.0
                && play_rect.left() >= window.left() - 1.0
                && play_rect.right() <= window.right() + 1.0,
            "scale {scale}: PLAY {play_rect:?} not inside band top={top_bar_bottom:.0}..footer={footer_top:.0}, window={window:?}"
        );

        // No interactive control overflows horizontally.
        for node in h.root().query_all_by(|n| {
            matches!(
                n.role(),
                egui::accesskit::Role::Button
                    | egui::accesskit::Role::ComboBox
                    | egui::accesskit::Role::CheckBox
                    | egui::accesskit::Role::TextInput
            )
        }) {
            let r = node.rect();
            assert!(
                r.left() >= window.left() - 1.0 && r.right() <= window.right() + 1.0,
                "Home scale {scale}: {:?} spans {:.0}..{:.0} of {:.0}",
                node.accesskit_node().label(),
                r.left(),
                r.right(),
                window.right()
            );
        }

        // Scroll bar reaches bottom (View all).
        tab_to(&mut h, "Page scroll bar");
        press(&mut h, Key::End);
        h.run_steps(12);
        let view_all = h.get_by_label_contains("View all").rect();
        assert!(
            view_all.bottom() <= footer_top + 1.0,
            "scale {scale}: View all {view_all:?} stayed below footer {footer_top:.0}"
        );

        // Case 2: No LARP installed shows the wider INSTALL LARP button, still without clipping.
        let mut app = demo_app(&format!("ui-small-dpi-install-{}", scale * 100.0));
        app.cfg.text_scale = scale;
        let empty = app.dirs.root.join("EmptyLarp");
        std::fs::create_dir_all(&empty).unwrap();
        app.cfg.larp_root = empty.to_string_lossy().into_owned();
        app.reload_files();
        let mut h = harness(app, [910.0, 464.0]);
        let ppp = h.ctx.pixels_per_point();
        let window = h.ctx.content_rect() * ppp;
        let top_bar_bottom = h
            .get_all_by_label("Home")
            .next()
            .unwrap()
            .rect()
            .bottom();
        let footer_top = h
            .get_all_by_label_contains("Support on Ko-fi")
            .next()
            .unwrap()
            .rect()
            .top();
        tab_to(&mut h, "INSTALL LARP");
        h.run_steps(24);
        let install_rect = h
            .get_by_role_and_label(egui::accesskit::Role::Button, "⬇  INSTALL LARP")
            .rect();
        assert!(
            install_rect.top() >= top_bar_bottom - 1.0
                && install_rect.bottom() <= footer_top + 1.0
                && install_rect.left() >= window.left() - 1.0
                && install_rect.right() <= window.right() + 1.0,
            "scale {scale}: INSTALL LARP {install_rect:?} not inside band top={top_bar_bottom:.0}..footer={footer_top:.0}, window={window:?}"
        );
    }
}

#[test]
fn small_high_dpi_settings_keeps_scroll_area_usable() {
    for scale in [1.0, 1.5, 2.0] {
        let mut app = demo_app(&format!("ui-small-dpi-settings-{}", scale * 100.0));
        app.cfg.text_scale = scale;
        app.page = Page::Settings;
        let mut h = harness(app, [910.0, 464.0]);
        let ppp = h.ctx.pixels_per_point();
        let top_bar_bottom = h
            .get_all_by_label("Home")
            .next()
            .unwrap()
            .rect()
            .bottom();
        let footer_top = h
            .get_all_by_label_contains("Support on Ko-fi")
            .next()
            .unwrap()
            .rect()
            .top();
        assert!(
            footer_top - top_bar_bottom >= 80.0 * ppp,
            "scale {scale}: central area collapsed ({top_bar_bottom:.0}..{footer_top:.0})"
        );
        tab_to(&mut h, "Reduce motion");
        h.run_steps(24);
        let toggle_rect = h
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Reduce motion")
            .rect();
        assert!(
            toggle_rect.top() >= top_bar_bottom - 1.0 && toggle_rect.bottom() <= footer_top + 1.0,
            "scale {scale}: Reduce motion {toggle_rect:?} not in band {top_bar_bottom:.0}..{footer_top:.0}"
        );
    }
}

#[test]
fn small_high_dpi_search_modal_stays_inside_window() {
    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    for scale in [1.5, 2.0] {
        let mut app = demo_app(&format!("ui-small-dpi-search-{}", scale * 100.0));
        app.cfg.text_scale = scale;
        let mut h = harness(app, [910.0, 464.0]);
        let window = h.ctx.content_rect() * h.ctx.pixels_per_point();
        h.key_press_modifiers(ctrl, Key::K);
        h.run_steps(3);
        h.event(egui::Event::Text("s".into()));
        h.run_steps(4);
        for _ in 0..8 {
            press(&mut h, Key::ArrowDown);
        }
        h.run_steps(12);
        let input = h.get_by_role(egui::accesskit::Role::TextInput).rect();
        assert!(
            window.contains_rect(input),
            "scale {scale}: search input {input:?} outside {window:?}"
        );
        let hint = h.get_by_label_contains("Esc to close").rect();
        assert!(
            hint.bottom() <= window.bottom() + 1.0,
            "scale {scale}: search footer hint {hint:?} clipped past {window:?}"
        );
    }
}

#[test]
fn small_high_dpi_search_resets_scroll_on_query_change_and_reopen() {
    use egui::accesskit::Role;
    use larpcity_launcher::core::search;

    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    let scroll_value = |h: &H| {
        h.get_by_role_and_label(Role::ScrollBar, "Search results scroll bar")
            .accesskit_node()
            .numeric_value()
            .unwrap_or(0.0)
    };
    let assert_first_row_visible = |h: &H, step: &str| {
        assert_eq!(h.state().app.search_selected, 0, "{step}: selection");
        assert!(
            scroll_value(h) < 1.0,
            "{step}: scroll bar stayed at {}",
            scroll_value(h)
        );
        let entries = h.state().app.search_entries();
        let hits = search::search(&entries, &h.state().app.search_query, 9);
        let first_label = format!("{}, {}", hits[0].title, hits[0].hint);
        let first = h.get_by_label(&first_label).rect();
        let input = h
            .get_by_role_and_label(Role::TextInput, "Search Launcher")
            .rect();
        let hint = h.get_by_label_contains("Esc to close").rect();
        assert!(
            first.top() >= input.bottom() - 1.0 && first.bottom() <= hint.top() + 1.0,
            "{step}: first hit {first:?} not visible between input={input:?} and hint={hint:?}"
        );
    };

    let mut app = demo_app("ui-small-dpi-search-reset");
    app.cfg.text_scale = 2.0;
    let mut h = harness(app, [910.0, 464.0]);

    // 1. Open Ctrl+K, scroll to bottom, then change query (also mid-animation) -> snaps back to top.
    h.key_press_modifiers(ctrl, Key::K);
    h.run_steps(3);
    h.event(egui::Event::Text("s".into()));
    h.run_steps(3);
    for _ in 0..8 {
        press(&mut h, Key::ArrowDown);
    }
    h.run_steps(12);
    assert!(
        scroll_value(&h) > 0.0,
        "expected overflowed search list to scroll down"
    );
    h.event(egui::Event::Text("e".into()));
    h.run_steps(24);
    assert_first_row_visible(&h, "query change");

    // Enter executes the visible first result (not a hidden stale row).
    let expected_page = {
        let entries = h.state().app.search_entries();
        let hits = search::search(&entries, &h.state().app.search_query, 9);
        hits[0].action.clone()
    };
    press(&mut h, Key::Enter);
    assert!(!h.state().app.search_open);
    if let larpcity_launcher::ui::app::Action::Go(page) = expected_page {
        assert_eq!(h.state().app.page, page);
    }

    // 2. Scroll down again, close with Esc, reopen via Ctrl+K -> resets to top.
    h.key_press_modifiers(ctrl, Key::K);
    h.run_steps(3);
    h.event(egui::Event::Text("s".into()));
    h.run_steps(3);
    for _ in 0..8 {
        h.key_press(Key::ArrowDown);
        h.run_steps(1);
    }
    h.run_steps(12);
    assert!(scroll_value(&h) > 0.0);
    press(&mut h, Key::Escape);
    assert!(!h.state().app.search_open);

    h.key_press_modifiers(ctrl, Key::K);
    h.run_steps(24);
    assert_first_row_visible(&h, "Ctrl+K reopen");

    // 3. Scroll down again, close with Esc, reopen via top-bar search button -> resets selection and scroll.
    for _ in 0..8 {
        press(&mut h, Key::ArrowDown);
    }
    h.run_steps(12);
    assert!(scroll_value(&h) > 0.0);
    assert!(h.state().app.search_selected > 0);
    press(&mut h, Key::Escape);
    assert!(!h.state().app.search_open, "Esc closed search before button click");
    let btn_rect = h.get_by_label("Search Launcher (Ctrl+K)").rect();
    // `egui_kittest::Node::click` passes physical AccessKit coords directly to egui,
    // which expects egui points when `text_scale` != 1.0.
    let at = btn_rect.center() / h.ctx.pixels_per_point();
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(2);
    }
    h.run_steps(24);
    assert!(
        h.state().app.search_open,
        "top-bar button {btn_rect:?} did not reopen search"
    );
    assert_first_row_visible(&h, "top-bar search reopen");
}

#[test]
fn keyboard_zoom_survives_focus_change_and_settings_reselect() {
    use egui::accesskit::Role;

    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    let click_at = |h: &mut H, at: egui::Pos2| {
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            h.run_steps(2);
        }
    };

    let mut app = demo_app("ui-keyboard-zoom");
    app.page = Page::Settings;
    let mut h = harness(app, [1200.0, 800.0]);
    assert!((h.ctx.zoom_factor() - 1.0).abs() < 1e-4);

    // Zoom with egui's built-in Ctrl+= shortcut twice (1.0 -> 1.1 -> 1.2) without touching cfg.text_scale.
    h.key_press_modifiers(ctrl, Key::Equals);
    h.run_steps(2);
    h.key_press_modifiers(ctrl, Key::Equals);
    h.run_steps(3);
    assert!(
        (h.ctx.zoom_factor() - 1.2).abs() < 1e-4,
        "expected keyboard zoom 1.2, got {}",
        h.ctx.zoom_factor()
    );
    assert!((h.state().app.cfg.text_scale - 1.0).abs() < 1e-4);

    // Toggling keyboard_focus on (Tab) and off (mouse click) must not wipe out keyboard zoom.
    press(&mut h, Key::Tab);
    h.run_steps(3);
    assert!(h.state().app.keyboard_focus);
    assert!(
        (h.ctx.zoom_factor() - 1.2).abs() < 1e-4,
        "Tab reset keyboard zoom to {}",
        h.ctx.zoom_factor()
    );

    click_at(&mut h, egui::pos2(8.0, 8.0));
    h.run_steps(3);
    assert!(!h.state().app.keyboard_focus);
    assert!(
        (h.ctx.zoom_factor() - 1.2).abs() < 1e-4,
        "mouse click reset keyboard zoom to {}",
        h.ctx.zoom_factor()
    );

    // Re-selecting the already saved 100 % option in Settings restores zoom to 1.0.
    let combo_rect = h
        .get_by_role_and_label(Role::ComboBox, "Text size")
        .rect();
    let combo_at = combo_rect.center() / h.ctx.pixels_per_point();
    click_at(&mut h, combo_at);
    h.run_steps(2);
    let option_rect = h
        .get_all_by_label("100 %")
        .find(|n| n.accesskit_node().role() != Role::ComboBox)
        .expect("100 % popup option")
        .rect();
    let option_at = option_rect.center() / h.ctx.pixels_per_point();
    click_at(&mut h, option_at);
    h.run_steps(3);
    assert!(
        (h.ctx.zoom_factor() - 1.0).abs() < 1e-4,
        "reselecting 100 % left zoom at {}",
        h.ctx.zoom_factor()
    );
}

#[test]
fn benchmark_button_and_cards_render_in_all_states() {
    use larpcity_launcher::core::benchmark::{BenchResult, BenchTracker, FgShown, Outcome, Phase};

    let sample_result = BenchResult {
        route: "downtown".into(),
        profile: "Series X".into(),
        build: "v1.4-rc.2".into(),
        title: demo::TITLE.into(),
        gpu: Some("Example Logged GPU".into()),
        log_name: "bench-ui.log".into(),
        save_id: "1a2b3c4d5e6f".into(),
        frames: 38_000,
        seconds: 640.0,
        fps: 59.38,
        low1_fps: 44.20,
        median_ms: 16.75,
        p95_ms: 18.50,
        p99_ms: 22.90,
        p999_ms: 33.00,
        longest_ms: 54.2,
        change_p95_ms: 2.25,
        over_50ms: 3,
        route_update_gap_s: Some(3.5),
        fg_shown: FgShown::Yes,
    };

    for (theme, size) in [
        (Theme::Dark, [1400.0, 800.0]),
        (Theme::Light, [1024.0, 640.0]),
    ] {
        let mut app = demo_app("ui-benchmark");
        app.cfg.theme = theme;
        let mut h = harness(app, size);
        assert!(has(&h, "Benchmark"));
        tab_to(&mut h, "Benchmark");

        let mut shown = std::collections::BTreeSet::new();
        let mut capture = |h: &H| {
            for n in h.root().query_all_by(|_| true) {
                shown.extend(n.accesskit_node().label().unwrap_or_default().chars());
            }
        };

        // Live warm-up state with frame-generation warning and user.ps1 note.
        let mut live = BenchTracker::new("Series X", "v1.4-rc.2", demo::TITLE, "bench-ui.log");
        live.feed_line("bench route: downtown: start (corner -2600 -1000, 2400 m square, 40 m up, 30 m/s, a lap about 320 s, save 1a2b3c4d5e6f)");
        live.feed_line("frame generation shown: 118.4 pictures/s (100 generated, 100 the title's, 0 late and left out)");
        h.state_mut().app.benchmark.set_live_for_test(live);
        h.state_mut().app.benchmark.user_ps1_note = true;
        h.run_steps(3);
        capture(&h);
        assert!(has(&h, "Benchmark running: downtown"));
        assert!(has(&h, "Warm-up (Lap 1 of 3, not counted)"));
        assert!(has(&h, "generated frames are not counted"));
        assert!(has(&h, "controls.ini"));
        assert!(has(&h, "bench-ui.log"));
        assert!(has(&h, "user.ps1 is not executed"));

        // Completed while still running: frozen card + Copy result shown immediately,
        // without stale warm-up frame-generation notice or Dismiss button.
        let mut live_done = BenchTracker::new("Series X", "v1.4-rc.2", demo::TITLE, "bench-ui.log");
        live_done.feed_line("larp           build dev (a development build, not a release), commit 0123456");
        live_done.feed_line("bench route: downtown: start (corner -2600 -1000, 2400 m square, 40 m up, 30 m/s, a lap about 320 s, save 1a2b3c4d5e6f)");
        live_done.feed_line("frame generation shown: 118.4 pictures/s (100 generated, 100 the title's, 0 late and left out)");
        live_done.feed_line("bench route: downtown: result of laps 2 to 3: frames=38000 seconds=640.0 fps=59.38 low1_fps=44.20 median_ms=16.75 p95_ms=18.50 p99_ms=22.90 p999_ms=33.00 longest_ms=54.2 change_p95_ms=2.25 over_50ms=3 fg_shown=no save=1a2b3c4d5e6f");
        h.state_mut().app.benchmark.set_live_for_test(live_done);
        h.run_steps(3);
        capture(&h);
        assert!(has(&h, "Benchmark complete: downtown"));
        assert!(has(&h, "game is still running"));
        assert!(has(&h, "380 slowest game frames"));
        assert!(has(&h, "dev / 0123456"));
        assert!(has(&h, "Frame generation (laps 2-3): not shown."));
        assert!(has(&h, "Copy result"));
        assert!(!has(&h, "Note: frame generation is active"));
        assert!(!has(&h, "Dismiss"));

        // Completed state: shows native present FPS, all fg_shown states, and never interpolated FPS.
        h.state_mut().app.benchmark.active = false;
        for (fg, expected) in [
            (FgShown::Yes, "Frame generation (laps 2-3): active (generated frames excluded)."),
            (FgShown::No, "Frame generation (laps 2-3): not shown."),
            (FgShown::Unknown, "Frame generation (laps 2-3): unknown."),
        ] {
            let mut r = sample_result.clone();
            r.fg_shown = fg;
            h.state_mut().app.benchmark.last = Some(Outcome::Completed(r));
            h.run_steps(3);
            capture(&h);
            assert!(has(&h, "Benchmark complete: downtown"));
            assert!(has(&h, "59.38"));
            assert!(has(&h, "380 slowest game frames"));
            assert!(has(&h, expected));
            assert!(has(&h, "Copy result"));
            assert!(has(&h, "bench-ui.log"));
            assert!(!has(&h, "118.4"));
        }
        click_in_view(&mut h, "Dismiss");
        assert!(h.state().app.benchmark.last.is_none());

        // No-result state.
        h.state_mut().app.benchmark.last = Some(Outcome::NoResult {
            reason: "a lap boundary was skipped.".into(),
            save_id: Some("1a2b3c4d5e6f".into()),
            profile: "Series X".into(),
            build: "v1.4-rc.2".into(),
            log_name: "bench-ui.log".into(),
            frame_gen_seen: false,
        });
        h.run_steps(3);
        capture(&h);
        assert!(has(&h, "Benchmark: no result (downtown)"));
        assert!(!has(&h, "slowest game frames"));
        assert!(has(&h, "a lap boundary was skipped."));
        click_in_view(&mut h, "Dismiss");

        // Interrupted state.
        h.state_mut().app.benchmark.last = Some(Outcome::Interrupted {
            reason: "Stopped before laps 2-3 finished.".into(),
            last_phase: Phase::Scoring { lap: 2 },
            save_id: Some("1a2b3c4d5e6f".into()),
            profile: "Series X".into(),
            build: "v1.4-rc.2".into(),
            log_name: "bench-ui.log".into(),
            frame_gen_seen: false,
        });
        h.run_steps(3);
        capture(&h);
        assert!(has(&h, "Benchmark interrupted: downtown"));
        assert!(has(&h, "Scoring (Lap 2 of 3)"));
        assert!(has(&h, "Collect logs"));
        click_in_view(&mut h, "Dismiss");

        // Verify all rendered characters across every benchmark state exist in bundled fonts.
        let font = egui::FontId::proportional(14.0);
        let missing: String = shown
            .iter()
            .filter(|c| !c.is_control() && !h.ctx.fonts_mut(|f| f.has_glyph(&font, **c)))
            .collect();
        assert!(missing.is_empty(), "missing glyphs: {missing:?}");
    }
}

/// Draws until `done`, for what goes on beside the launcher.
fn wait_for(h: &mut H, done: impl Fn(&H) -> bool) {
    for _ in 0..600 {
        if done(h) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
        h.run_steps(1);
    }
    panic!("still not done after half a minute");
}

/// A made-up Windows PC with 32 GB of memory: `left_gb` for the game, on `kind` of drive.
fn made_up_pc(app: &mut App, left_gb: u64, kind: larp_pccheck::DriveKind) {
    use larp_pccheck::{Drive, PageFile, RamSpeed, SystemCommit};
    use larpcity_launcher::core::pccheck::{Reading, Role};
    const GIB: u64 = 1 << 30;
    let drive = Drive {
        id: "made-up".into(),
        letter: Some(b'D'),
        free: Some(300 * GIB),
        kind: Some(kind),
    };
    app.sys.os = "Windows 11 (build 26100)".into();
    app.sys.ram_mb = 32 << 10;
    app.pc.made_up = Some(Reading {
        commit: Some(SystemCommit { used: 0, limit: left_gb * GIB }),
        page_files: Some(vec![PageFile { drive: Some(b'C'), size: GIB, most: GIB }]),
        page_drives: vec![(b'C', 100 * GIB)],
        ram_speed: Some(RamSpeed::At(6000)),
        driver_date: None,
        power_saver: Some(false),
        drives: vec![(Role::Game, drive.clone()), (Role::Saves, drive)],
        card_window: Some(8 * GIB),
        developer_mode: Some(false),
    });
}

/// Home mentions what was found until the player has seen it; the page always shows it,
/// with what to do and a button that opens the right place.
#[test]
fn the_pc_checks_say_what_to_do_and_home_mentions_them_once() {
    use larp_pccheck::DriveKind;
    use larpcity_launcher::core::Os;
    const NOTE: &str = "the PC checks have advice for you";
    let mut app = demo_app("ui-pc-checks");
    app.os = Os::Windows;
    made_up_pc(&mut app, 22, DriveKind::HardDisk);
    let dirs = app.dirs.clone();
    let mut h = harness(app, [1400.0, 800.0]);
    assert!(has(&h, NOTE) && has(&h, "Memory left for the game, Drive."));
    click(&mut h, "Show the PC checks");
    assert_eq!(h.state().app.page, Page::PcChecks);
    assert!(has(&h, "2 things worth a look."));
    assert!(has(&h, "About 22 GB left. The game needs about 24 GB."));
    assert!(has(&h, "D: for the game and your saves. Hard disk, 300 GB free."));
    // Unknown things are there, and are not counted.
    assert!(has(&h, "NOT KNOWN, AND NO SIGN OF A PROBLEM") && has(&h, "No graphics card recognised."));
    click_in_view(&mut h, "Open Windows About page");
    assert_eq!(h.state().app.opened, ["ms-settings:about"]);

    // Looking again takes what the PC says then.
    made_up_pc(&mut h.state_mut().app, 40, DriveKind::HardDisk);
    click_in_view(&mut h, "Check again");
    assert!(has(&h, "1 thing worth a look.") && !has(&h, "About 22 GB left"));

    h.state_mut().app.page = Page::Home;
    h.run_steps(3);
    assert!(has(&h, NOTE) && !has(&h, "Memory left for the game"));
    click(&mut h, "Do not mention it again");
    assert!(!has(&h, NOTE));
    assert_eq!(Config::load(&dirs).pc_checks_seen, ["drive-D"]);
    // Something new is mentioned, without what the player knows already.
    made_up_pc(&mut h.state_mut().app, 22, DriveKind::HardDisk);
    h.state_mut().app.check_pc_again();
    h.run_steps(3);
    assert!(has(&h, NOTE) && has(&h, "advice for you: Memory left for the game."));
    // A danger is mentioned whatever was dismissed.
    h.state_mut().app.pc_findings_seen();
    made_up_pc(&mut h.state_mut().app, 8, DriveKind::HardDisk);
    h.state_mut().app.check_pc_again();
    h.run_steps(3);
    assert!(has(&h, "Warning: something on this PC can end the game."));
    assert!(!has(&h, "Do not mention it again"));
}

/// Only a danger is asked about, once, and every answer is in reach of the keyboard.
#[test]
fn play_asks_first_only_when_the_pc_can_end_the_game() {
    use larp_pccheck::DriveKind;
    const QUESTION: &str = "The game may not run well on this PC right now";
    let running = |h: &H| h.state().app.running.is_some();

    let mut app = demo_app("ui-pc-play");
    made_up_pc(&mut app, 8, DriveKind::Ssd);
    let mut h = harness(app, [1024.0, 640.0]);
    h.state_mut().app.play();
    h.run_steps(3);
    assert!(has(&h, QUESTION) && has(&h, "About 8 GB left") && !running(&h));
    click(&mut h, "Cancel");
    assert!(!has(&h, QUESTION) && !running(&h));
    h.state_mut().app.play();
    h.run_steps(3);
    tab_to(&mut h, "Play anyway");
    press(&mut h, Key::Tab);
    press(&mut h, Key::Enter);
    assert!(!running(&h) && h.state().app.page == Page::PcChecks, "the checks are shown");
    h.state_mut().app.play();
    h.run_steps(3);
    click(&mut h, "Play anyway");
    assert!(running(&h) && !has(&h, QUESTION), "{:?}", h.state().app.notices);
    h.state_mut().app.stop();
    wait_for(&mut h, |h| h.state().app.running.is_none());
    // The player has answered; the next PLAY starts.
    h.state_mut().app.play();
    assert!(running(&h));
    h.state_mut().app.stop();
    wait_for(&mut h, |h| h.state().app.running.is_none());

    // Worth a look is not a reason to ask, and neither is what is not known.
    let mut app = demo_app("ui-pc-play-look");
    made_up_pc(&mut app, 22, DriveKind::HardDisk);
    app.play();
    assert!(app.running.is_some() && app.pc.question.is_none(), "{:?}", app.notices);
    app.stop();
    let mut app = demo_app("ui-pc-play-unknown");
    app.pc.made_up = Some(Default::default());
    app.play();
    assert!(app.running.is_some() && app.pc.question.is_none(), "{:?}", app.notices);
    app.stop();
}

/// A card the table has settings for, as it reports itself.
fn rtx_3070() -> GpuInfo {
    GpuInfo::from_adapters(vec![Adapter {
        name: "NVIDIA GeForce RTX 3070".into(),
        vendor: Vendor::Nvidia,
        vram: 8192 << 20,
        driver: String::new(),
    }])
}

/// The setup of a player with that card, up to the step with the PC.
fn setup_at_pc(dirs: &AppDirs, d: &demo::Demo) -> H {
    let mut h = first_start(dirs, d);
    h.state_mut().app.gpu = rtx_3070();
    click(&mut h, "Use this folder");
    click(&mut h, "Continue");
    assert!(has(&h, PC_STEP));
    h
}

/// A game started without the launcher keeps the recommended settings from being looked
/// at. Once it is closed they are there when the step is shown the next time.
#[cfg(target_os = "linux")]
#[test]
fn the_setup_looks_again_after_a_game_started_elsewhere_was_closed() {
    let (d, dirs, _) = new_player("ui-setup-game-elsewhere");
    let mut h = first_start(&dirs, &d);
    h.state_mut().app.gpu = rtx_3070();
    let game = h.state().app.processes.join("4242");
    std::fs::create_dir_all(&game).unwrap();
    std::fs::write(game.join("cmdline"), "Z:\\Larp\\bin\\larp.exe\0run\0").unwrap();
    click(&mut h, "Use this folder");
    click(&mut h, "Continue");
    assert!(has(&h, PC_STEP) && has(&h, "The game is open."));
    // With the game still there it is the same after another look.
    click(&mut h, "Back");
    click(&mut h, "Continue");
    assert!(has(&h, PC_STEP) && has(&h, "The game is open."));

    std::fs::remove_dir_all(&game).unwrap();
    h.run_steps(3);
    assert!(
        has(&h, "The game is open."),
        "the processes are not read every frame"
    );
    click(&mut h, "Continue");
    click(&mut h, "Back");
    assert!(has(&h, PC_STEP) && !has(&h, "The game is open."));
    assert!(has(&h, "Use these settings"));
}

/// Every file under `dir` with what is in it.
fn all_files(dir: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                dirs.push(entry.path());
            } else {
                found.insert(entry.path(), std::fs::read(entry.path()).unwrap());
            }
        }
    }
    found
}

/// The whole setup without an answer: the game folder is not known afterwards, and no
/// file of LARP's is there that was not before.
#[test]
fn every_step_of_the_setup_can_be_skipped() {
    let (d, dirs, _) = new_player("ui-setup-skip");
    let before = all_files(&d.larp_root);
    let mut h = first_start(&dirs, &d);
    h.state_mut().app.gpu = rtx_3070();
    made_up_pc(&mut h.state_mut().app, 40, larp_pccheck::DriveKind::Ssd);
    for step in 1..=4 {
        assert!(has(&h, &format!("Step {step} of 5")));
        click_in_view(&mut h, "Skip this step");
    }
    assert!(has(&h, "Choose Your Look") && !has(&h, "Skip this step"));
    click(&mut h, "Get Started");
    let app = &h.state().app;
    assert!(app.cfg.onboarded && app.game.is_none());
    assert!(app.cfg.first_full_screen.is_none() && app.cfg.first_recommended.is_none());
    assert!(all_files(&d.larp_root) == before, "nothing of LARP's was written");
    assert!(!app.undo_offered());

    // With the game folder, and the rest skipped, it is the same.
    let (d, dirs, _) = new_player("ui-setup-skip-rest");
    let mut h = setup_at_pc(&dirs, &d);
    let before = all_files(&d.larp_root);
    assert!(has(&h, "Use these settings") && has(&h, "Only what is ticked is set"));
    click_in_view(&mut h, "Skip this step");
    assert!(has(&h, QUESTION));
    click_in_view(&mut h, "Skip this step");
    click(&mut h, "Get Started");
    assert!(all_files(&d.larp_root) == before);
    // The rule for a small card and no saves is as it was.
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesS);
}

/// One click takes the list, and it is written with the answer on the window at the end.
#[test]
fn the_recommended_settings_are_set_when_the_setup_is_over() {
    let (d, dirs, menu) = new_player("ui-setup-agree");
    let settings = menu.with_file_name("settings.ini");
    let mut h = setup_at_pc(&dirs, &d);
    for line in ["Console: Series S", "Texture detail: 1 level down"] {
        assert!(has(&h, line), "{line}");
    }
    click_in_view(&mut h, "Use these settings");
    assert!(has(&h, QUESTION));
    click(&mut h, "Continue");
    assert!(!settings.exists() && !menu.exists(), "nothing is written before the end");
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesX);
    click(&mut h, "Get Started");
    let app = &h.state().app;
    assert_eq!(app.cfg.profile, ConsoleProfile::SeriesS);
    assert!(app.undo_offered() && app.recommended.is_none(), "{:?}", app.notices);
    let read = |file: &std::path::Path| std::fs::read_to_string(file).unwrap_or_default();
    assert_eq!(read(&menu), "display_mode = borderless\nrecommend_prompt = done\n");
    assert!(read(&settings).contains("upscaler_mode = balanced"));
    assert!(read(&settings).contains("texture_detail = 1 level down"));

    // A line without its tick stays out, also the console, which then no rule sets.
    let (d, dirs, menu) = new_player("ui-setup-untick");
    let settings = menu.with_file_name("settings.ini");
    let mut h = setup_at_pc(&dirs, &d);
    for line in ["Console: Series S", "Texture detail: 1 level down"] {
        click_in_view(&mut h, line);
    }
    click_in_view(&mut h, "Use these settings");
    click(&mut h, "Continue");
    click(&mut h, "Get Started");
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesX);
    assert!(read(&settings).contains("upscaler_mode = balanced"));
    assert!(!read(&settings).contains("texture_detail"));

    // Nothing ticked at all: no settings, and the console is not chosen for the player.
    let (d, dirs, menu) = new_player("ui-setup-untick-all");
    let mut h = setup_at_pc(&dirs, &d);
    for item in &mut h.state_mut().app.setup_pc.review.as_mut().unwrap().items {
        item.on = false;
    }
    h.run_steps(3);
    assert!(!has(&h, "Use these settings"));
    click_in_view(&mut h, "Continue");
    click(&mut h, "Continue");
    click(&mut h, "Get Started");
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesX);
    assert!(!menu.with_file_name("settings.ini").exists());

    // Taken, then thought better of.
    let (d, dirs, menu) = new_player("ui-setup-back");
    let mut h = setup_at_pc(&dirs, &d);
    click_in_view(&mut h, "Use these settings");
    click(&mut h, "Back");
    click_in_view(&mut h, "Skip this step");
    click(&mut h, "Continue");
    click(&mut h, "Get Started");
    assert_eq!(read(&menu), "display_mode = borderless\n");
    assert!(!menu.with_file_name("settings.ini").exists());
}

/// Files the player has already: skipped they stay as they are, byte for byte, and with
/// a yes only the lines on the list change, which go back the same way.
#[test]
fn the_setup_leaves_the_files_of_a_player_alone_without_a_yes() {
    const SETTINGS: &str = "; mine\r\n[picture]\r\nupscaler_mode = native ; for photos\r\nhdr = on\r\n";
    const MENU: &str = "display_mode = windowed\nstyle = new\n";
    for agree in [false, true] {
        let (d, dirs, menu) = new_player("ui-setup-files");
        let settings = menu.with_file_name("settings.ini");
        std::fs::create_dir_all(menu.parent().unwrap()).unwrap();
        std::fs::write(&settings, SETTINGS).unwrap();
        std::fs::write(&menu, MENU).unwrap();
        let mut h = setup_at_pc(&dirs, &d);
        assert!(has(&h, "Step 3 of 4"), "the window is not asked about");
        let before = all_files(&d.larp_root);
        click_in_view(&mut h, if agree { "Use these settings" } else { "Skip this step" });
        click(&mut h, "Get Started");
        if !agree {
            assert!(all_files(&d.larp_root) == before);
            continue;
        }
        let now = std::fs::read_to_string(&settings).unwrap();
        assert!(now.starts_with("; mine\r\n[picture]\r\nupscaler_mode = balanced ; for photos\r\nhdr = on\r\n"), "{now}");
        assert!(std::fs::read_to_string(&menu).unwrap().starts_with(MENU));
        h.state_mut().app.undo_recommended();
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), SETTINGS);
        assert_eq!(std::fs::read_to_string(&menu).unwrap(), MENU);
    }
}

#[test]
fn a_card_the_launcher_does_not_know_gets_no_settings_and_no_blame() {
    let (d, dirs, _) = new_player("ui-setup-unknown");
    let mut h = first_start(&dirs, &d);
    let app = &mut h.state_mut().app;
    app.os = larpcity_launcher::core::Os::Windows;
    let menu = app.data_dir().join(demo::PROFILE).join("menu_style.ini");
    app.sys = Default::default();
    app.pc.made_up = Some(Default::default());
    click(&mut h, "Use this folder");
    click(&mut h, "Continue");
    assert!(has(&h, PC_STEP) && has(&h, "No graphics card recognised"));
    assert!(has(&h, "Nothing was found that gets in the game's way."));
    assert!(has(&h, "cannot tell for certain which model"));
    assert!(!has(&h, "Use these settings"));
    click_in_view(&mut h, "Continue");
    click(&mut h, "Continue");
    click(&mut h, "Get Started");
    assert_eq!(std::fs::read_to_string(&menu).unwrap(), "display_mode = borderless\n");
    assert!(!menu.with_file_name("settings.ini").exists());
}

/// The step names the worst findings and says where the rest is.
#[test]
fn the_setup_shows_what_the_pc_checks_found() {
    use larp_pccheck::{DriveKind, RamSpeed};
    let (d, dirs, _) = new_player("ui-setup-found");
    let mut h = first_start(&dirs, &d);
    let app = &mut h.state_mut().app;
    app.os = larpcity_launcher::core::Os::Windows;
    made_up_pc(app, 8, DriveKind::HardDisk);
    let pc = app.pc.made_up.as_mut().unwrap();
    pc.power_saver = Some(true);
    pc.ram_speed = Some(RamSpeed::Below { configured: 2133, rated: 3200 });
    click(&mut h, "Use this folder");
    click(&mut h, "Continue");
    assert!(has(&h, "1 thing can end the game, and 3 more are worth a look."));
    assert!(has(&h, "Memory left for the game: About 8 GB left."));
    assert!(has(&h, "Speed of the memory: 2133 MT/s"));
    assert!(has(&h, "Drive: D: for the game and your saves. Hard disk"));
    assert!(!has(&h, "Power saver is on") && has(&h, "1 more, and all of this again"));
}

/// Agreed to before there is a LARP: set when there is one, but never over the settings
/// of a folder that has been played from.
#[test]
fn what_was_agreed_to_waits_for_a_larp_without_settings() {
    for played in [false, true] {
        let (d, dirs, menu) = new_player("ui-setup-later");
        let settings = menu.with_file_name("settings.ini");
        let away = d.home.join("not here yet");
        std::fs::rename(&d.larp_root, &away).unwrap();
        let mut h = setup_at_pc(&dirs, &d);
        click_in_view(&mut h, "Texture detail: 1 level down");
        click_in_view(&mut h, "Use these settings");
        click(&mut h, "Continue");
        click(&mut h, "Get Started");
        drop(h);
        assert!(!d.larp_root.exists() || all_files(&d.larp_root).is_empty());
        let kept = Config::load(&dirs).first_recommended.expect("kept until then");
        assert!(kept.lines.iter().any(|(key, _, to)| key == "upscaler_mode" && to == "balanced"));

        let _ = std::fs::remove_dir_all(&d.larp_root);
        std::fs::rename(&away, &d.larp_root).unwrap();
        if played {
            std::fs::create_dir_all(menu.parent().unwrap()).unwrap();
            std::fs::write(&settings, "[picture]\nhdr = on\n").unwrap();
        }
        let app = App::new(dirs.clone(), Net::new(false), rtx_3070());
        assert!(app.cfg.first_recommended.is_none() && app.cfg.first_full_screen.is_none());
        assert_eq!(Config::load(&dirs).first_recommended, None);
        let text = std::fs::read_to_string(&settings).unwrap();
        if played {
            assert_eq!(text, "[picture]\nhdr = on\n");
            assert!(!menu.exists());
            assert!(app.notices.iter().any(|n| n.text.contains("were not set")), "{:?}", app.notices);
        } else {
            assert!(text.contains("upscaler_mode = balanced"), "{text}");
            assert!(!text.contains("texture_detail"), "it was not ticked: {text}");
            assert_eq!(app.cfg.profile, ConsoleProfile::SeriesS);
            assert!(std::fs::read_to_string(&menu).unwrap().contains("display_mode = borderless"));
            assert!(app.undo_offered());
        }
    }
}

#[test]
fn only_the_last_finished_setup_counts_when_larp_is_installed_later() {
    for (untick_all, end) in [
        (false, "Close the setup"),
        (false, "Get Started"),
        (true, "Get Started"),
    ] {
        let (d, dirs, menu) = new_player("ui-setup-reconsider");
        let mut cfg = Config::load(&dirs);
        cfg.larp_root = d.home.join("not here yet").to_string_lossy().into_owned();
        cfg.save(&dirs).unwrap();
        let mut h = setup_at_pc(&dirs, &d);
        click_in_view(&mut h, "Use these settings");
        click(&mut h, "Continue");
        click(&mut h, "Get Started");
        let first = Config::load(&dirs);
        assert!(first.first_recommended.is_some());
        assert_eq!(first.first_full_screen, Some(true));

        h.state_mut().app.run_setup_again();
        h.run_steps(3);
        click_in_view(&mut h, "Use this folder");
        click(&mut h, "Continue");
        assert!(has(&h, "Use these settings"));
        if untick_all {
            let review = h.state_mut().app.setup_pc.review.as_mut().expect("PC settings");
            for item in &mut review.items {
                item.on = false;
            }
            h.run_steps(3);
            click_in_view(&mut h, "Continue");
        } else {
            click_in_view(&mut h, "Skip this step");
        }
        assert!(has(&h, QUESTION));
        click_in_view(&mut h, "Skip this step");
        let finished = end == "Get Started";
        click_in_view(&mut h, end);
        assert!(!h.state().app.in_setup());
        drop(h);

        let mut last = Config::load(&dirs);
        if finished {
            assert_eq!(last.first_recommended, None);
            assert_eq!(last.first_full_screen, None);
        } else {
            assert_eq!(last.first_recommended, first.first_recommended);
            assert_eq!(last.first_full_screen, first.first_full_screen);
        }
        last.larp_root = d.larp_root.to_string_lossy().into_owned();
        last.save(&dirs).unwrap();
        let app = App::new(dirs.clone(), Net::new(false), rtx_3070());
        assert!(app.larp_installed() && app.profile().is_some());
        assert_eq!(menu.exists(), !finished);
        assert_eq!(menu.with_file_name("settings.ini").exists(), !finished);
        assert_eq!(app.undo_offered(), !finished);
    }
}

/// Agreed to for a folder with settings. It counts for that very folder and not for
/// another one, and not once there are saves, which another console would hide.
#[test]
fn what_was_agreed_to_stays_with_the_folder_it_was_shown_for() {
    for (other, saves) in [(false, false), (false, true), (true, false), (true, true)] {
        let (d, dirs, menu) = new_player("ui-setup-other-folder");
        const SETTINGS: &str = "[picture]\nhdr = on\n";
        let settings = menu.with_file_name("settings.ini");
        std::fs::create_dir_all(menu.parent().unwrap()).unwrap();
        std::fs::write(&settings, SETTINGS).unwrap();
        // The folder of the setup: settings in it, and no LARP yet.
        let linux_env = App::new(dirs.clone(), Net::new(false), GpuInfo::default()).places().linux_env;
        let away = d.home.join("LARP for later");
        if other {
            let mut cfg = Config::load(&dirs);
            cfg.larp_root = d.home.join("first folder").to_string_lossy().into_owned();
            cfg.save(&dirs).unwrap();
            let data = d.home.join("first folder/data");
            // Linux shares data across installs unless a different folder is selected.
            if let Some(env) = &linux_env {
                std::fs::create_dir_all(env.parent().unwrap()).unwrap();
                std::fs::write(env, format!("LARP_DATA_DIR='{}'\n", data.display())).unwrap();
            }
            let first = data.join(demo::PROFILE).join("settings.ini");
            std::fs::create_dir_all(first.parent().unwrap()).unwrap();
            std::fs::write(&first, SETTINGS).unwrap();
        } else {
            std::fs::rename(&d.larp_root, &away).unwrap();
            std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
            std::fs::write(&settings, SETTINGS).unwrap();
        }
        let mut h = setup_at_pc(&dirs, &d);
        assert!(has(&h, "Step 3 of 4"), "the settings are seen");
        click_in_view(&mut h, "Use these settings");
        click(&mut h, "Get Started");
        drop(h);
        let mut cfg = Config::load(&dirs);
        let kept = cfg.first_recommended.clone().expect("kept until there is a LARP");
        assert!(kept.lines.iter().any(|(key, _, to)| key == "console" && to == "series-s"));

        if other {
            if let Some(env) = &linux_env {
                std::fs::remove_file(env).unwrap();
            }
            cfg.larp_root = d.larp_root.to_string_lossy().into_owned();
            cfg.save(&dirs).unwrap();
        } else {
            if linux_env.is_none() {
                std::fs::remove_dir_all(&d.larp_root).unwrap();
            }
            std::fs::rename(&away, &d.larp_root).unwrap();
        }
        if saves {
            let storage = settings.with_file_name("storage");
            std::fs::create_dir_all(&storage).unwrap();
            std::fs::write(storage.join("SGTA00000"), b"a save").unwrap();
        }
        let app = App::new(dirs.clone(), Net::new(false), rtx_3070());
        assert!(app.larp_installed() && app.profile().is_some());
        assert_eq!(larpcity_launcher::core::saves::any(&app.places().data), saves);
        assert_eq!(app.cfg.first_recommended, None);
        let now = std::fs::read_to_string(&settings).unwrap();
        if other || saves {
            assert_eq!(app.cfg.profile, ConsoleProfile::SeriesX, "{other} {saves}");
            assert_eq!(now, SETTINGS);
            assert!(!app.undo_offered());
            assert!(app.notices.iter().any(|n| n.text.contains("were not set")), "{:?}", app.notices);
        } else {
            assert_eq!(app.cfg.profile, ConsoleProfile::SeriesS);
            assert!(now.contains("upscaler_mode = balanced"), "{now}");
            assert!(app.undo_offered());
        }
    }
}

/// Two games with settings in one data folder: what was agreed to for one is not set
/// for the other, which the player chose in a setup that they closed.
#[test]
fn what_was_agreed_to_for_one_game_is_not_set_for_another() {
    for same in [true, false] {
        let (d, dirs, menu) = new_player("ui-setup-two-games");
        const SETTINGS: &str = "[picture]\nhdr = on\n";
        const OTHER: &str = "0F0F0F0F";
        let game = d.home.join("Other Game Folder");
        std::fs::create_dir_all(&game).unwrap();
        for entry in std::fs::read_dir(&d.game_dir).unwrap().flatten() {
            if entry.path().is_file() {
                std::fs::copy(entry.path(), game.join(entry.file_name())).unwrap();
            }
        }
        let config = game.join("MicrosoftGame.config");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, text.replace(demo::PROFILE, OTHER)).unwrap();
        let first = menu.with_file_name("settings.ini");
        let other = first.parent().unwrap().with_file_name(OTHER).join("settings.ini");
        // LARP comes later: its folder is there, its program is not.
        let marker = larpcity_launcher::core::larp::package_markers(larpcity_launcher::core::Os::current())[0];
        let exe = d.larp_root.join(marker);
        std::fs::rename(&exe, d.home.join("larp.exe")).unwrap();
        for file in [&first, &other] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, SETTINGS).unwrap();
        }
        let mut h = setup_at_pc(&dirs, &d);
        assert!(!h.state().app.larp_installed());
        click_in_view(&mut h, "Use these settings");
        click(&mut h, "Get Started");
        assert!(Config::load(&dirs).first_recommended.is_some());
        h.state_mut().app.run_setup_again();
        h.run_steps(3);
        if !same {
            assert!(h.state_mut().app.choose_game_dir(&game.to_string_lossy()));
        }
        h.state_mut().app.close_setup();
        drop(h);

        std::fs::rename(d.home.join("larp.exe"), &exe).unwrap();
        let app = App::new(dirs.clone(), Net::new(false), rtx_3070());
        assert!(app.larp_installed() && app.cfg.first_recommended.is_none());
        assert_eq!(app.profile().as_deref(), Some(if same { demo::PROFILE } else { OTHER }));
        assert_eq!(std::fs::read_to_string(&other).unwrap(), SETTINGS);
        let set = std::fs::read_to_string(&first).unwrap() != SETTINGS;
        assert_eq!((set, app.undo_offered()), (same, same));
        let console = if same { ConsoleProfile::SeriesS } else { ConsoleProfile::SeriesX };
        assert_eq!(app.cfg.profile, console);
    }
}

/// Back from the step with the PC to choose another folder for the saves: the step
/// looks again, and what was agreed to for the folder before does not count.
#[test]
fn the_setup_looks_again_when_the_folder_of_the_saves_changes() {
    let (d, dirs, _) = new_player("ui-setup-new-saves");
    let mut h = setup_at_pc(&dirs, &d);
    let ticked = |h: &H| {
        let review = h.state().app.setup_pc.review.as_ref().expect("settings");
        review.items.iter().any(|i| i.change.line.key == "console" && i.on)
    };
    assert!(ticked(&h), "Series S for a player without saves");
    click_in_view(&mut h, "Use these settings");
    assert!(has(&h, QUESTION));
    click(&mut h, "Back");
    click_in_view(&mut h, "Back");

    let mine = d.home.join("my saves");
    let storage = mine.join(demo::PROFILE).join("storage");
    std::fs::create_dir_all(&storage).unwrap();
    std::fs::write(storage.join("SGTA00000"), b"a save").unwrap();
    let app = &mut h.state_mut().app;
    app.apply_data_dir(larpcity_launcher::core::larp::DataFolder::Saves, mine.to_string_lossy());
    assert!(!app.setup_pc.agreed);
    h.run_steps(3);
    click(&mut h, "Continue");
    assert!(has(&h, PC_STEP) && has(&h, "Step 3 of 4"), "with saves the window is not asked about");
    assert!(!ticked(&h), "the console of a player with saves is their own choice");
}

/// Again from Settings: the choices made since stay, whether it is closed half way or
/// gone through.
#[test]
fn the_setup_can_be_run_again_from_settings() {
    let (d, dirs, menu) = new_player("ui-setup-again");
    let mut h = setup_at_pc(&dirs, &d);
    click_in_view(&mut h, "Skip this step");
    click(&mut h, "Continue");
    click(&mut h, "Get Started");
    // The player's own choice, against the rule of the first start.
    h.state_mut().app.cfg.profile = ConsoleProfile::SeriesX;
    h.state_mut().app.save_cfg();
    let before = all_files(&d.larp_root);

    for gone_through in [false, true] {
        h.state_mut().app.page = Page::Settings;
        h.run_steps(3);
        click_in_view(&mut h, "Run the setup again");
        assert!(has(&h, "Select Your Game Folder") && has(&h, "Step 1 of 4"), "no question on the window");
        assert!(Config::load(&dirs).onboarded, "closed now, the launcher opens as usual");
        click_in_view(&mut h, "Use this folder");
        if gone_through {
            for _ in 0..2 {
                click_in_view(&mut h, "Skip this step");
            }
            click(&mut h, "Get Started");
        } else {
            click_in_view(&mut h, "Close the setup");
        }
        assert!(!h.state().app.in_setup() && !has(&h, "Step "));
        assert!(all_files(&d.larp_root) == before);
        assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesX);
    }
    // And this time the player takes the settings.
    h.state_mut().app.run_setup_again();
    h.run_steps(3);
    click_in_view(&mut h, "Use this folder");
    click(&mut h, "Continue");
    click_in_view(&mut h, "Use these settings");
    click(&mut h, "Get Started");
    assert_eq!(h.state().app.cfg.profile, ConsoleProfile::SeriesS);
    assert!(std::fs::read_to_string(menu.with_file_name("settings.ini")).unwrap().contains("balanced"));
}

/// The way on is in the window at every size and text size, whatever the list holds, and
/// the end of the list is in reach of the wheel and of the keyboard.
#[test]
fn the_buttons_of_the_setup_stay_in_view_and_the_list_above_them_scrolls() {
    const LAST: &str = "Only what is ticked is set";
    for (size, scale) in [
        ([1400.0, 800.0], 1.0),
        ([860.0, 560.0], 1.0),
        ([1400.0, 800.0], 1.5),
        ([860.0, 560.0], 1.5),
    ] {
        let (d, dirs, _) = new_player("ui-setup-fits");
        let mut h = first_start(&dirs, &d);
        let app = &mut h.state_mut().app;
        app.os = larpcity_launcher::core::Os::Windows;
        app.gpu = rtx_3070();
        made_up_pc(app, 22, larp_pccheck::DriveKind::HardDisk);
        click(&mut h, "Use this folder");
        click(&mut h, "Continue");
        assert!(has(&h, PC_STEP) && has(&h, "Texture detail: 1 level down"));
        h.set_size(egui::vec2(size[0], size[1]));
        h.run_steps(1);
        // From here on the same window has fewer points.
        h.state_mut().app.cfg.text_scale = scale;
        h.run_steps(4);
        let points = h.ctx.content_rect().size();
        assert!((points.x * scale - size[0]).abs() < 1.0, "{points:?} for {size:?} x {scale}");
        // Nodes report physical pixels.
        let window = h.ctx.content_rect() * h.ctx.pixels_per_point();
        let at = |h: &H, name: &str| h.query_all_by_label_contains(name).next().unwrap().rect();
        let what = format!("{size:?} x {scale}");
        let in_view = |h: &H| {
            for name in ["Back", "Use these settings", "Skip this step", "Step 3 of 5"] {
                let r = at(h, name);
                assert!(window.expand(1.0).contains_rect(r), "{what}: {name} {r:?} in {window:?}");
            }
        };
        in_view(&h);
        let reached = |h: &H| {
            let line = at(h, LAST);
            line.top() > window.top() && line.bottom() <= at(h, "Back").top()
        };
        assert!(!reached(&h), "{what}: there is more than fits");

        // Over the list, not over the buttons.
        h.event(egui::Event::PointerMoved(egui::pos2(points.x / 2.0, 100.0)));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -5000.0),
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(40);
        assert!(reached(&h), "{what}: by the wheel, {:?}", at(&h, LAST));
        in_view(&h);

        tab_to(&mut h, "Page scroll bar");
        press(&mut h, Key::Home);
        h.run_steps(20);
        assert!(!reached(&h), "{what}: back at the top");
        press(&mut h, Key::End);
        h.run_steps(20);
        assert!(reached(&h), "{what}: by the keyboard, {:?}", at(&h, LAST));
        in_view(&h);
        tab_to(&mut h, "Use these settings");
        press(&mut h, Key::Enter);
        assert!(has(&h, QUESTION), "{what}");
    }
}
