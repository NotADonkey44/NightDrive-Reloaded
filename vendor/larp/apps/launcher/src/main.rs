// SPDX-License-Identifier: GPL-3.0-or-later
// No console window on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui;
use larpcity_launcher::core::config::{AppDirs, Theme};
use larpcity_launcher::core::links;
use larpcity_launcher::core::startup::{PATIENCE, Startup, Step};
use larpcity_launcher::core::{gpu, large_pages, net::Net, sysinfo};
use larpcity_launcher::core::savesync::{Last, Question, Side, decide::Why, places::Place};
use larpcity_launcher::ui::app::sync::{Dialog, Status};
use larpcity_launcher::ui::app::{Action, ModsTab, Page, SYNC_SECTION};
use larpcity_launcher::ui::{App, Shell, widgets, window_fit};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// Walks every screen in both looks and saves a PNG of each (`--screenshots <dir>`).
struct Tour {
    out: PathBuf,
    index: usize,
    frames: u32,
    waiting: bool,
    /// When the current screen was set up: a picture waits for scrolling and other
    /// motion to end, however fast the frames come.
    since: Instant,
    /// The window's size in points, to resize only when a picture asks for another.
    size: [f32; 2],
    /// The game's banner picture, put aside for the picture of Home without one.
    banner: Option<PathBuf>,
    /// The mods list, put aside for the picture of the empty Mods page.
    mods: Vec<larpcity_launcher::core::mods::Mod>,
}

const SCREENS: [&str; 32] = [
    "onboarding-1-folder",
    "onboarding-2-game",
    "onboarding-3-pc",
    "onboarding-4-window",
    "onboarding-5-look",
    "home",
    "mods",
    "mods-browse",
    "achievements",
    "settings",
    "settings-larp",
    "console",
    "versions",
    "pc-checks",
    "about",
    "search",
    "home-keyboard-focus",
    "onboarding-keyboard-focus",
    "home-no-banner",
    "messages",
    "mods-empty",
    "save-sync-off",
    "save-sync",
    "save-sync-choice",
    // Smaller windows and larger text. The ones at 150 % come last: the size is set
    // while the text is still at 100 %.
    "home-1280x720",
    "settings-1280x720",
    "home-1024x640",
    "settings-1024x640",
    "onboarding-3-pc-860x560",
    "home-150pct",
    "settings-150pct",
    "onboarding-3-pc-150pct",
];

/// The card of the tour, and another for the step that shows recommended settings: there
/// are none for a card whose name does not tell what it is.
fn sample_card(recommended: bool) -> gpu::GpuInfo {
    let (name, gb) = if recommended {
        ("Example RTX card", 8)
    } else {
        ("Example graphics card", 12)
    };
    gpu::GpuInfo::from_adapters(vec![gpu::Adapter {
        name: name.into(),
        vendor: gpu::Vendor::Nvidia,
        vram: gb << 30,
        driver: "1.0".into(),
    }])
}

/// Made-up states of the save sync for its pictures. No sync runs in them.
fn sample_sync(app: &mut App, screen: &str) {
    const SENT: u64 = 1_797_960_300;
    app.sync = Default::default();
    app.cfg.sync_folder.clear();
    if !screen.starts_with("save-sync") {
        return;
    }
    app.find_sync_places();
    app.sync.places = vec![Place {
        name: "OneDrive",
        dir: "C:\\Users\\Alex\\OneDrive".into(),
    }];
    if screen == "save-sync-off" {
        return;
    }
    app.cfg.sync_folder = "C:\\Users\\Alex\\OneDrive".into();
    app.sync.last = Some(Last {
        unix: SENT,
        pc_name: "LAPTOP".into(),
        this_pc: false,
    });
    app.sync.status = Status {
        text: "This PC has the newest saves.".into(),
        problem: false,
    };
    if screen == "save-sync-choice" {
        let side = |id: Option<&str>, pc_name: &str, unix, bytes| Side {
            id: id.map(str::to_owned),
            pc_name: pc_name.into(),
            unix,
            files: 41,
            bytes,
        };
        app.sync.status = Status {
            text: "There are new saves on both sides. Choose which ones to go on with.".into(),
            problem: true,
        };
        app.sync.question = Some(Question::sample(
            Why::Both,
            vec![
                side(None, "DESK", SENT - 5_400, 3_460_000),
                side(Some("sample"), "LAPTOP", SENT, 3_512_000),
            ],
        ));
        app.sync.dialog = Some(Dialog::Choose { starting: true });
    }
}

impl Tour {
    fn setup(&mut self, ctx: &egui::Context, app: &mut App, theme: Theme, screen: &str) {
        app.cfg.theme = theme;
        app.search_open = false;
        app.notices.clear();
        app.cfg.onboarded = !screen.starts_with("onboarding");
        // The demo player has saves; force the question into onboarding screenshots.
        // (The step with the PC reads the files, and would take it out again.)
        app.gpu = sample_card(screen.starts_with("onboarding-3"));
        app.setup_pc = Default::default();
        app.look_for_setup();
        app.first_window.asked = !app.cfg.onboarded;
        app.cfg.text_scale = if screen.ends_with("150pct") { 1.5 } else { 1.0 };
        let size = if screen.ends_with("1280x720") {
            [1280.0, 720.0]
        } else if screen.ends_with("1024x640") {
            [1024.0, 640.0]
        } else if screen.ends_with("860x560") {
            [860.0, 560.0]
        } else {
            [1400.0, 800.0]
        };
        if size != self.size {
            self.size = size;
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.into()));
        }
        if let Some(game) = &mut app.game {
            if screen == "home-no-banner" {
                self.banner = game.hero.take();
            } else if let Some(banner) = self.banner.take() {
                game.hero = Some(banner);
            }
        }
        // Each picture starts as a mouse user would see it: nothing focused, no rings.
        app.keyboard_focus = false;
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        if screen == "messages" {
            use larpcity_launcher::ui::app::NoticeKind;
            app.notify(NoticeKind::Info, "The game closed after 42 min.");
            app.notify(NoticeKind::Success, "Saves backed up.");
            app.notify(
                NoticeKind::Error,
                "The download does not match its published SHA-256 and was deleted.",
            );
        }
        if screen == "mods-empty" {
            self.mods = std::mem::take(&mut app.mods);
        } else if !self.mods.is_empty() {
            app.mods = std::mem::take(&mut self.mods);
        }
        sample_sync(app, screen);
        match screen {
            "onboarding-1-folder" | "onboarding-keyboard-focus" => app.onboarding_step = 0,
            "onboarding-2-game" => app.onboarding_step = 1,
            "onboarding-3-pc" | "onboarding-3-pc-860x560" | "onboarding-3-pc-150pct" => app.onboarding_step = 2,
            "onboarding-4-window" => app.onboarding_step = 3,
            "onboarding-5-look" => app.onboarding_step = 4,
            "settings-1280x720" | "settings-1024x640" | "settings-150pct" => {
                app.page = Page::Settings;
            }
            s if s.starts_with("home") || s == "messages" => app.page = Page::Home,
            "mods" | "mods-empty" => {
                app.page = Page::Mods;
                app.mods_tab = ModsTab::Installed;
            }
            "mods-browse" => {
                app.page = Page::Mods;
                app.mods_tab = ModsTab::Browse;
            }
            "achievements" => app.page = Page::Achievements,
            "settings" => app.page = Page::Settings,
            "settings-larp" => app.run_action(Action::Setting("LARP_FRAME_GENERATION")),
            s if s.starts_with("save-sync") => app.go_to_section(SYNC_SECTION),
            "console" => {
                app.page = Page::Console;
                if app.console.is_empty() {
                    app.play();
                }
            }
            "versions" => app.page = Page::Versions,
            "pc-checks" => app.page = Page::PcChecks,
            "about" => app.page = Page::About,
            _ => {
                app.page = Page::Home;
                app.search_open = true;
                app.search_query = "frame".into();
                app.focus_search = true;
            }
        }
    }

    /// For the keyboard-focus pictures: how many times Tab is pressed before the shot.
    fn tabs(&self) -> u32 {
        match SCREENS[self.index % SCREENS.len()] {
            "home-keyboard-focus" => 11,
            "onboarding-keyboard-focus" => 3,
            _ => 0,
        }
    }

    fn step(&mut self, ctx: &egui::Context, app: &mut App) {
        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        let themes = [("dark", Theme::Dark), ("light", Theme::Light)];
        if let Some(image) = shot {
            let (theme_name, _) = themes[self.index / SCREENS.len() % 2];
            let number = self.index % SCREENS.len();
            let file = self.out.join(format!(
                "{theme_name}-{:02}-{}.png",
                number + 1,
                SCREENS[number]
            ));
            let [w, h] = image.size;
            if let Some(png) =
                image::RgbaImage::from_raw(w as u32, h as u32, image.as_raw().to_vec())
            {
                let _ = png.save(file);
            }
            self.index += 1;
            self.frames = 0;
            self.waiting = false;
            if self.index == SCREENS.len() * 2 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        }
        if self.frames == 0 && !self.waiting {
            let (_, theme) = themes[self.index / SCREENS.len() % 2];
            self.setup(ctx, app, theme, SCREENS[self.index % SCREENS.len()]);
            self.since = Instant::now();
        }
        // The stand-in "game" of the Console picture ends on its own time; its closing
        // note belongs in no other picture.
        if SCREENS[self.index % SCREENS.len()] != "messages" {
            app.notices.clear();
        }
        self.frames += 1;
        // A few frames for layout, textures and the stand-in's output to settle.
        let settled = self.since.elapsed() >= std::time::Duration::from_millis(900);
        if self.frames >= 25 && settled && !self.waiting {
            self.waiting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(30));
    }
}

struct Launcher {
    shell: Shell,
    tour: Option<Tour>,
    /// `--measure-start <file>`: write the time to the third frame and close.
    measure: Option<(PathBuf, Instant, u32)>,
    startup: Arc<Startup>,
    /// The number of the first picture. A picture can take more than one `update`.
    first: Option<u64>,
    /// Actual window decoration state captured at startup (changing the setting takes effect next start).
    decorations: bool,
    /// Tracks scale synchronization and post-drag settle timing across frames.
    fit_tracker: window_fit::FitTracker,
}

impl Launcher {
    fn fit_to_work_area(&mut self, ctx: &egui::Context) {
        if self.tour.is_some() {
            return;
        }
        let vp = ctx.input(|i| i.viewport().clone());
        if vp.minimized == Some(true) || vp.maximized == Some(true) || vp.fullscreen == Some(true) {
            return;
        }
        let zoom = ctx.zoom_factor();
        let native_scale = ctx.native_pixels_per_point().unwrap_or(1.0);
        // Skip the transition frame after native_scale or zoom changes because eframe collects
        // viewport rects before egui applies the new pixels_per_point.
        if !self.fit_tracker.sync_scale(native_scale, zoom) {
            ctx.request_repaint();
            return;
        }
        let ppp = native_scale * zoom;
        let current_inner_px = vp.inner_rect.map(|r| [r.width() * ppp, r.height() * ppp]);
        let current_outer_pos_px = vp.outer_rect.map(|r| [r.left() * ppp, r.top() * ppp]);

        #[cfg(windows)]
        let (work, fit_scale, insets_px, send_position) = {
            let (point_px, primary_fallback) = match vp.outer_rect {
                Some(outer) => {
                    let c = outer.center();
                    (((c.x * ppp).round() as i32, (c.y * ppp).round() as i32), false)
                }
                None => ((0, 0), true),
            };
            let Some(area) = monitor_work_area(point_px, primary_fallback) else {
                return;
            };
            let insets = if !self.decorations {
                [0.0, 0.0]
            } else if let (Some(outer), Some(inner)) = (vp.outer_rect, vp.inner_rect) {
                [
                    ((outer.width() - inner.width()) * ppp).max(0.0),
                    ((outer.height() - inner.height()) * ppp).max(0.0),
                ]
            } else {
                framed_window_insets_px(area.dpi)
            };
            (area.work, area.native_scale, insets, true)
        };

        #[cfg(not(windows))]
        let (work, fit_scale, insets_px, send_position) = {
            let Some(monitor) = vp.monitor_size else {
                return;
            };
            (
                window_fit::WorkArea::from_size(monitor.x * ppp, monitor.y * ppp),
                native_scale,
                [0.0, 0.0],
                false,
            )
        };

        let dragging = ctx.input(|i| i.pointer.any_down()) || {
            #[cfg(windows)]
            {
                mouse_button_down()
            }
            #[cfg(not(windows))]
            {
                false
            }
        };

        match self.fit_tracker.step(window_fit::FitInput {
            now: Instant::now(),
            work,
            fit_scale,
            native_scale,
            zoom,
            insets_px,
            current_inner_px,
            current_outer_pos_px,
            send_position,
            has_outer: vp.outer_rect.is_some(),
            dragging,
        }) {
            window_fit::FitDecision::None => {}
            window_fit::FitDecision::RepaintNextFrame => ctx.request_repaint(),
            window_fit::FitDecision::RepaintAfter(delay) => ctx.request_repaint_after(delay),
            window_fit::FitDecision::Apply { clamp, send_min } => {
                if send_min {
                    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(
                        window_fit::px_to_egui_points(clamp.min_inner_size_px, ppp).into(),
                    ));
                }
                if let Some(size_px) = clamp.inner_size_px {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                        window_fit::px_to_egui_points(size_px, ppp).into(),
                    ));
                }
                if let Some(pos_px) = clamp.outer_pos_px {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                        window_fit::px_to_egui_points(pos_px, ppp).into(),
                    ));
                }
            }
        }
    }
}

/// Before the shell and the app in it, which wait a moment for a copy of the saves or a
/// sync that runs.
impl Drop for Launcher {
    fn drop(&mut self) {
        // (An error in the launcher has a line of its own.)
        if !std::thread::panicking() {
            self.startup.closes();
        }
    }
}

impl eframe::App for Launcher {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // The tour presses Tab itself, one press a frame, so the focus ring can be pictured.
        if let Some(tour) = &self.tour {
            // Wherever the mouse happens to rest must not show up as a hovered control.
            raw.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::PointerMoved(_)
                        | egui::Event::MouseMoved(_)
                        | egui::Event::PointerButton { .. }
                )
            });
            if (3..3 + tour.tabs()).contains(&tour.frames) {
                for pressed in [true, false] {
                    raw.events.push(egui::Event::Key {
                        key: egui::Key::Tab,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let picture = ctx.cumulative_frame_nr();
        if *self.first.get_or_insert(picture) == picture {
            self.startup.reach(Step::Picture);
            ctx.request_repaint();
        } else {
            // The window is shown when the first picture is painted.
            self.startup.reach(Step::Shown);
        }
        if let Some(tour) = &mut self.tour {
            tour.step(ctx, &mut self.shell.app);
        }
        self.shell.ui(ctx);
        self.fit_to_work_area(ctx);
        if let Some((file, started, frames)) = &mut self.measure {
            *frames += 1;
            if *frames == 3 {
                let _ = std::fs::write(file, format!("{}\n", started.elapsed().as_millis()));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
        }
    }
}

fn main() -> eframe::Result {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The launcher's own second start, as administrator, for one change of one right.
    if let Some(change) = args.first().and_then(|arg| large_pages::Change::of_flag(arg)) {
        let sid = args.get(1).map_or("", String::as_str);
        std::process::exit(large_pages::apply_elevated(change, sid) as i32);
    }
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
    };
    // `--demo <dir>` builds a stand-in game and Larp folder there and uses it: no real install is touched.
    let (dirs, demo) = match value("--demo") {
        Some(dir) => match larpcity_launcher::demo::existing(&dir)
            .map(Ok)
            .unwrap_or_else(|| larpcity_launcher::demo::try_build(&dir))
        {
            Ok(demo) => (demo.dirs, true),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        },
        None => (AppDirs::discover(), false),
    };
    // From here on whatever holds the start up, or ends it, is said and logged.
    let startup = Startup::begin(&dirs.root);
    startup.watch(PATIENCE, links::show_error);
    let crash = startup.clone();
    std::panic::set_hook(Box::new(move |info| {
        let text = crash.crashed(&info.to_string());
        eprintln!("{text}");
        // On another thread: this one may be in the middle of drawing the window.
        let _ = std::thread::spawn(move || links::show_error(&text)).join();
    }));
    // The tour only draws: no browser, file manager or dialog is opened from it, and
    // the pictures show a made-up PC rather than this one.
    let touring = args.iter().any(|a| a == "--screenshots");
    let card = if touring {
        sample_card(false)
    } else {
        gpu::detect().clone()
    };
    // LARP keeps some of a player's files outside the Larp folder (on Linux nearly
    // all of them). A demo runs as a made-up player with a home inside the demo
    // folder, so it never shows or changes the real ones.
    let mut app = if demo {
        App::new(dirs, Net::new(false), card)
    } else {
        App::for_player(dirs, Net::new(false), card)
    };
    app.dry_open = touring;
    if demo {
        app.pc.made_up = Some(larpcity_launcher::core::pccheck::Reading::example());
    }
    for card in &app.gpu.adapters {
        startup.note(&format!("{}, driver {}", card.name, card.driver));
    }
    if touring {
        app.sys.os = "Example system".into();
        app.sys.cpu = "Example processor".into();
        app.sys.ram_mb = 32 * 1024;
    }
    let tour = value("--screenshots").map(|out| {
        let _ = std::fs::create_dir_all(&out);
        Tour {
            out,
            index: 0,
            frames: 0,
            waiting: false,
            since: Instant::now(),
            size: [1400.0, 800.0],
            banner: None,
            mods: Vec::new(),
        }
    });
    let decorations = app.cfg.system_title_bar;
    let viewport = egui::ViewportBuilder::default()
        .with_title(larpcity_launcher::APP_NAME)
        .with_app_id("larpcity-launcher")
        .with_inner_size(window_fit::DEFAULT_INNER_SIZE)
        .with_min_inner_size(window_fit::DEFAULT_MIN_INNER_SIZE)
        .with_decorations(decorations)
        .with_icon(widgets::window_icon());
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    #[cfg(windows)]
    {
        options.window_builder = Some(Box::new(move |mut vb| {
            // winit has already enabled Per-Monitor V2 DPI awareness before invoking this hook.
            if let Some(area) = monitor_work_area((0, 0), true) {
                let insets = if decorations {
                    framed_window_insets_px(area.dpi)
                } else {
                    [0.0, 0.0]
                };
                let fit = window_fit::fit_window(area.work, area.native_scale, insets);
                vb = vb
                    .with_inner_size(window_fit::px_to_egui_points(
                        fit.inner_size_px,
                        area.native_scale,
                    ))
                    .with_min_inner_size(window_fit::px_to_egui_points(
                        fit.min_inner_size_px,
                        area.native_scale,
                    ))
                    .with_position(window_fit::px_to_egui_points(
                        fit.outer_pos_px,
                        area.native_scale,
                    ));
            }
            vb
        }));
    }
    let measure = value("--measure-start").map(|f| (f, started, 0));
    // On X11 the window library ends the program without a word when this library
    // is missing: say what to install, in the terminal and in a dialog if there is one.
    #[cfg(unix)]
    {
        let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()));
        if let Some(problem) =
            sysinfo::missing_window_library(wayland, &library_loads)
        {
            let text = startup.failed(&problem);
            eprintln!("{text}");
            links::show_error(&text);
            std::process::exit(1);
        }
    }
    startup.reach(Step::Window);
    let opening = startup.clone();
    let shown = eframe::run_native(
        larpcity_launcher::APP_NAME,
        options,
        Box::new(move |cc| {
            // Before the first frame, so that frame already has them.
            larpcity_launcher::ui::theme::install_fonts(&cc.egui_ctx, true);
            Ok(Box::new(Launcher {
                shell: Shell::new(app),
                tour,
                measure,
                startup: opening,
                first: None,
                decorations,
                fit_tracker: window_fit::FitTracker::default(),
            }))
        }),
    );
    // Without a window there is nowhere else to say why.
    let problem = match &shown {
        Err(eframe::Error::NoGlutinConfigs(..)) => Some(sysinfo::NO_OPENGL.to_string()),
        Err(error @ (eframe::Error::Glutin(_) | eframe::Error::OpenGL(_))) => {
            Some(sysinfo::opengl_failed(&error.to_string()))
        }
        Err(error) => Some(format!("The launcher cannot open its window ({error}).")),
        Ok(()) => None,
    };
    if let Some(problem) = problem {
        let text = startup.failed(&problem);
        eprintln!("{text}");
        links::show_error(&text);
    }
    startup.ends();
    shown
}

#[cfg(windows)]
struct MonitorWorkArea {
    work: window_fit::WorkArea,
    native_scale: f32,
    dpi: u32,
}

#[cfg(windows)]
fn monitor_work_area(point_px: (i32, i32), primary_fallback: bool) -> Option<MonitorWorkArea> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
        MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    let flags = if primary_fallback {
        MONITOR_DEFAULTTOPRIMARY
    } else {
        MONITOR_DEFAULTTONEAREST
    };
    // SAFETY: `MONITORINFO` is zeroed and initialized with its exact byte size before
    // calling `GetMonitorInfoW`; a null `HMONITOR` returns early without dereferencing.
    unsafe {
        let monitor = MonitorFromPoint(
            POINT {
                x: point_px.0,
                y: point_px.1,
            },
            flags,
        );
        if monitor.is_null() {
            return None;
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let dpi = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0
            && dpi_x > 0
        {
            dpi_x
        } else {
            96
        };
        let r = info.rcWork;
        Some(MonitorWorkArea {
            work: window_fit::WorkArea {
                left: r.left as f32,
                top: r.top as f32,
                right: r.right as f32,
                bottom: r.bottom as f32,
            },
            native_scale: dpi as f32 / 96.0,
            dpi,
        })
    }
}

#[cfg(windows)]
fn framed_window_insets_px(dpi: u32) -> [f32; 2] {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
    use windows_sys::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` points to a valid mutable `RECT` for the duration of the call.
    let ok = unsafe { AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, 0, 0, dpi) };
    if ok != 0 {
        [
            (rect.right - rect.left).max(0) as f32,
            (rect.bottom - rect.top).max(0) as f32,
        ]
    } else {
        let scale = dpi as f32 / 96.0;
        [16.0 * scale, 40.0 * scale]
    }
}

#[cfg(windows)]
fn mouse_button_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
    };

    // These are the buttons of the mouse itself: the right one drags where they are swapped.
    [VK_LBUTTON, VK_RBUTTON].into_iter().any(|button| {
        // SAFETY: `GetAsyncKeyState` reads global button state with no pointers or lifetimes.
        unsafe { GetAsyncKeyState(i32::from(button)) < 0 }
    })
}

/// Whether the system can load the library of this file name.
#[cfg(unix)]
fn library_loads(name: &str) -> bool {
    let Ok(name) = std::ffi::CString::new(name) else {
        return false;
    };
    // SAFETY: `name` is a NUL-terminated string that outlives the call; a handle
    // that was opened is closed again at once and not used.
    unsafe {
        let handle = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY);
        if handle.is_null() {
            false
        } else {
            libc::dlclose(handle);
            true
        }
    }
}
