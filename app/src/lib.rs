// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal Android front-end for the sb4a root module.
//!
//! The module stays CLI-first: this app only runs the existing `sb4a` binary
//! through `su` and renders its JSON. No core logic is duplicated here.
//!
//! The visual language is the FlClash dashboard: near-black canvas, large
//! soft-shadowed cards, tonal blocks, one vivid brand accent, a hero figure,
//! a circular start/stop control, paired speed tiles and a floating dock.

#![cfg(target_os = "android")]

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui;
use eframe::epaint::text::{FontInsert, InsertFontFamily};
use eframe::{App, Frame, NativeOptions};
use serde::Deserialize;
use winit::platform::android::activity::AndroidApp;

const SB4A: &str = "/data/adb/modules/sb4a/bin/sb4a";
const STATUS_CMD: &str = "out=$(/data/adb/modules/sb4a/bin/sb4a status 2>/dev/null); printf '%s\\n' \"$out\"; echo __SB4A_AUTOSTART__; cat /data/adb/sb4a/boot.json 2>/dev/null || true; echo __SB4A_CORE_MEM__; pid=$(printf '%s' \"$out\" | sed -n 's/.*\"core\":{\"pid\":\\([0-9][0-9]*\\).*/\\1/p'); [ -n \"$pid\" ] && awk '/^VmRSS:/{rss=$2} /^RssAnon:/{anon=$2} END{if (rss != \"\") print rss, anon}' /proc/$pid/status 2>/dev/null; echo __SB4A_NIGHT__; cmd uimode night 2>/dev/null || true";
const LOG_CMD: &str =
    "tail -n 300 /data/adb/sb4a/runtime/core.log 2>/dev/null || echo '(暂无日志)'";
const REFRESH_EVERY: Duration = Duration::from_secs(10);
const SHARE_REFRESH_EVERY: Duration = Duration::from_secs(10);
const IP_REFRESH_EVERY: Duration = Duration::from_secs(60);
/// Matches the CLI's `MAX_CONFIG_BYTES`; bigger clipboard text is rejected
/// before it crosses the `su` pipe.
const MAX_IMPORT_BYTES: usize = 8 << 20;
const RADIUS: u8 = 30;
const DOCK_HEIGHT: f32 = 64.0;
const DOCK_TOP: f32 = 8.0;
const DOCK_BOTTOM: f32 = 10.0;
const DOCK_SIDE: f32 = 10.0;

const BOLD_FAMILY: &str = "sb4a-bold";
static BOLD_LOADED: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );
    let theme_app = app.clone();
    let options = NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    if let Err(err) = eframe::run_native(
        "sb4a",
        options,
        Box::new(move |cc| Ok(Box::new(Sb4aApp::new(cc, theme_app)))),
    ) {
        log::error!("failed to start sb4a app: {err}");
    }
}

fn add_fonts(ctx: &egui::Context) {
    // The phone ships a full CJK font. Loading it keeps the APK small and
    // makes profile names and logs readable.
    const CJK: &str = "/system/fonts/NotoSansCJK-Regular.ttc";
    if let Ok(bytes) = std::fs::read(CJK) {
        ctx.add_font(FontInsert::new(
            "system-cjk",
            egui::FontData::from_owned(bytes),
            vec![
                InsertFontFamily {
                    family: egui::FontFamily::Proportional,
                    priority: egui::epaint::text::FontPriority::Highest,
                },
                InsertFontFamily {
                    family: egui::FontFamily::Monospace,
                    priority: egui::epaint::text::FontPriority::Lowest,
                },
            ],
        ));
    } else {
        log::warn!("CJK font not found at {CJK}");
    }

    // FlClash's figures and titles are bold; the system CJK face only ships
    // regular, so load the bold Latin face for ASCII figures and names.
    const BOLD: &str = "/system/fonts/DroidSans-Bold.ttf";
    if let Ok(bytes) = std::fs::read(BOLD) {
        ctx.add_font(FontInsert::new(
            "system-bold",
            egui::FontData::from_owned(bytes),
            vec![InsertFontFamily {
                family: egui::FontFamily::Name(BOLD_FAMILY.into()),
                priority: egui::epaint::text::FontPriority::Highest,
            }],
        ));
        BOLD_LOADED.store(true, Ordering::Relaxed);
    } else {
        log::warn!("bold font not found at {BOLD}");
    }
}

fn bold_font(size: f32) -> egui::FontId {
    if BOLD_LOADED.load(Ordering::Relaxed) {
        egui::FontId::new(size, egui::FontFamily::Name(BOLD_FAMILY.into()))
    } else {
        egui::FontId::proportional(size)
    }
}

fn font_for(text: &str, size: f32) -> egui::FontId {
    if text.is_ascii() {
        bold_font(size)
    } else {
        egui::FontId::proportional(size)
    }
}

/// Tag names from subscriptions are full of emoji, and the bundled fonts have
/// no outline emoji glyphs, so rendering them verbatim shows tofu boxes. Strip
/// them for display only; commands still use the original tag.
fn display_tag(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for ch in text.chars() {
        let code = ch as u32;
        let emoji = matches!(
            code,
            0x1F000..=0x1FAFF
                | 0x2600..=0x27BF
                | 0x2B00..=0x2BFF
                | 0x2190..=0x21FF
                | 0x2900..=0x297F
                | 0xFE00..=0xFE0F
                | 0x200D
                | 0x20E3
                | 0x3030
                | 0x303D
                | 0x3297
                | 0x3299
        );
        if emoji {
            continue;
        }
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "未命名".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn text_width(ui: &egui::Ui, text: &str, font: egui::FontId) -> f32 {
    ui.ctx().fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE)
            .size()
            .x
    })
}

fn text_semibold(
    painter: &egui::Painter,
    pos: egui::Pos2,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    align: egui::Align2,
) {
    painter.text(pos, align, text, font.clone(), color);
    painter.text(pos + egui::vec2(0.35, 0.0), align, text, font, color);
}

fn fit_text(
    ui: &egui::Ui,
    text: &str,
    max_size: f32,
    min_size: f32,
    max_width: f32,
) -> (String, egui::FontId) {
    let ascii = text.is_ascii();
    let font_at = |size: f32| {
        if ascii {
            bold_font(size)
        } else {
            egui::FontId::proportional(size)
        }
    };
    let ellipsis = if ascii { "..." } else { "…" };
    let mut size = max_size;
    loop {
        let font = font_at(size);
        let width = text_width(ui, text, font.clone());
        if width <= max_width {
            return (text.to_owned(), font);
        }
        if size > min_size {
            size = (size * max_width / width).max(min_size);
            continue;
        }
        let mut clipped = text.to_owned();
        while !clipped.is_empty() {
            clipped.pop();
            let trial = format!("{clipped}{ellipsis}");
            let trial_font = font_at(size);
            if text_width(ui, &trial, trial_font.clone()) <= max_width {
                return (trial, trial_font);
            }
        }
        return (ellipsis.to_owned(), font_at(size));
    }
}

fn middle_clip(ui: &egui::Ui, text: &str, max_width: f32, size: f32) -> String {
    let font = egui::FontId::proportional(size);
    if text_width(ui, text, font.clone()) <= max_width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = chars.len();
    loop {
        if keep <= 1 {
            return "…".to_owned();
        }
        keep -= 1;
        let head_len = keep / 2;
        let tail_len = keep - head_len;
        let head: String = chars[..head_len].iter().collect();
        let tail: String = chars[chars.len() - tail_len..].iter().collect();
        let trial = format!("{head}…{tail}");
        if text_width(ui, &trial, font.clone()) <= max_width {
            return trial;
        }
    }
}

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    page: egui::Color32,
    card: egui::Color32,
    tone: egui::Color32,
    tone2: egui::Color32,
    on_page: egui::Color32,
    on_page_variant: egui::Color32,
    primary: egui::Color32,
    on_primary: egui::Color32,
    ok_container: egui::Color32,
    on_ok_container: egui::Color32,
    warn: egui::Color32,
    warn_container: egui::Color32,
    on_warn_container: egui::Color32,
    error: egui::Color32,
    error_container: egui::Color32,
    on_error_container: egui::Color32,
    outline: egui::Color32,
}

impl Palette {
    fn light() -> Self {
        let primary = egui::Color32::from_rgb(29, 124, 70);
        Self {
            dark: false,
            page: egui::Color32::from_rgb(242, 245, 241),
            card: egui::Color32::WHITE,
            tone: egui::Color32::from_rgb(237, 241, 236),
            tone2: egui::Color32::from_rgb(226, 231, 226),
            on_page: egui::Color32::from_rgb(23, 27, 23),
            on_page_variant: egui::Color32::from_rgb(89, 97, 90),
            primary,
            on_primary: egui::Color32::WHITE,
            ok_container: egui::Color32::from_rgb(210, 245, 224),
            on_ok_container: egui::Color32::from_rgb(6, 57, 27),
            warn: egui::Color32::from_rgb(122, 89, 0),
            warn_container: egui::Color32::from_rgb(255, 226, 168),
            on_warn_container: egui::Color32::from_rgb(42, 29, 0),
            error: egui::Color32::from_rgb(179, 38, 30),
            error_container: egui::Color32::from_rgb(249, 222, 220),
            on_error_container: egui::Color32::from_rgb(65, 14, 11),
            outline: egui::Color32::from_rgb(118, 125, 118),
        }
    }

    fn dark() -> Self {
        let primary = egui::Color32::from_rgb(91, 227, 141);
        Self {
            dark: true,
            page: egui::Color32::from_rgb(14, 16, 15),
            card: egui::Color32::from_rgb(27, 30, 28),
            tone: egui::Color32::from_rgb(37, 42, 38),
            tone2: egui::Color32::from_rgb(47, 53, 48),
            on_page: egui::Color32::from_rgb(242, 244, 240),
            on_page_variant: egui::Color32::from_rgb(174, 183, 174),
            primary,
            on_primary: egui::Color32::from_rgb(6, 33, 15),
            ok_container: egui::Color32::from_rgb(21, 59, 37),
            on_ok_container: egui::Color32::from_rgb(185, 245, 206),
            warn: egui::Color32::from_rgb(255, 211, 122),
            warn_container: egui::Color32::from_rgb(74, 58, 0),
            on_warn_container: egui::Color32::from_rgb(255, 226, 168),
            error: egui::Color32::from_rgb(255, 180, 171),
            error_container: egui::Color32::from_rgb(105, 0, 5),
            on_error_container: egui::Color32::from_rgb(255, 218, 214),
            outline: egui::Color32::from_rgb(74, 81, 74),
        }
    }

    fn for_theme(theme: egui::Theme) -> Self {
        match theme {
            egui::Theme::Dark => Self::dark(),
            egui::Theme::Light => Self::light(),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct InsetsPx {
    top: f32,
    bottom: f32,
    left: f32,
    right: f32,
}

fn update_system_chrome(app: &AndroidApp, light_content: bool) -> Option<InsetsPx> {
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }) else {
        log::warn!("invalid JVM for system chrome");
        return None;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        log::warn!("could not attach to JVM for system chrome");
        return None;
    };
    let activity = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr().cast()) };
    let mut insets = None;
    let result = (|| -> jni::errors::Result<()> {
        let window = env
            .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?
            .l()?;
        if window.is_null() {
            return Ok(());
        }
        if AndroidApp::sdk_version() >= 30 {
            let controller = env
                .call_method(
                    &window,
                    "getInsetsController",
                    "()Landroid/view/WindowInsetsController;",
                    &[],
                )?
                .l()?;
            if !controller.is_null() {
                let mask = 0x8 | 0x10;
                let appearance = if light_content { mask } else { 0 };
                env.call_method(
                    &controller,
                    "setSystemBarsAppearance",
                    "(II)V",
                    &[
                        jni::objects::JValue::Int(appearance),
                        jni::objects::JValue::Int(mask),
                    ],
                )?;
            }
        } else {
            let decor = env
                .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
                .l()?;
            let flags = if light_content { 0x2000 | 0x10 } else { 0 };
            env.call_method(
                &decor,
                "setSystemUiVisibility",
                "(I)V",
                &[jni::objects::JValue::Int(flags)],
            )?;
        }
        let decor = env
            .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
            .l()?;
        let window_insets = env
            .call_method(
                &decor,
                "getRootWindowInsets",
                "()Landroid/view/WindowInsets;",
                &[],
            )?
            .l()?;
        if window_insets.is_null() {
            return Ok(());
        }
        if AndroidApp::sdk_version() >= 30 {
            // WindowInsets.Type.systemBars() = statusBars | navigationBars | captionBar
            let values = env
                .call_method(
                    &window_insets,
                    "getInsets",
                    "(I)Landroid/graphics/Insets;",
                    &[jni::objects::JValue::Int(0x1 | 0x2 | 0x4)],
                )?
                .l()?;
            if !values.is_null() {
                insets = Some(InsetsPx {
                    top: env.get_field(&values, "top", "I")?.i()? as f32,
                    bottom: env.get_field(&values, "bottom", "I")?.i()? as f32,
                    left: env.get_field(&values, "left", "I")?.i()? as f32,
                    right: env.get_field(&values, "right", "I")?.i()? as f32,
                });
            }
        } else {
            insets = Some(InsetsPx {
                top: env
                    .call_method(&window_insets, "getSystemWindowInsetTop", "()I", &[])?
                    .i()? as f32,
                bottom: env
                    .call_method(&window_insets, "getSystemWindowInsetBottom", "()I", &[])?
                    .i()? as f32,
                left: env
                    .call_method(&window_insets, "getSystemWindowInsetLeft", "()I", &[])?
                    .i()? as f32,
                right: env
                    .call_method(&window_insets, "getSystemWindowInsetRight", "()I", &[])?
                    .i()? as f32,
            });
        }
        Ok(())
    })();
    if let Err(err) = result {
        log::warn!("failed to update system chrome: {err}");
    }
    std::mem::forget(activity);
    insets
}

fn clipboard_text(app: &AndroidApp) -> Result<String, String> {
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }
        .map_err(|_| "无法连接 Android 运行时".to_owned())?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|_| "无法读取剪贴板".to_owned())?;
    let activity = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr().cast()) };
    let result = (|| -> jni::errors::Result<String> {
        let service = env.new_string("clipboard")?;
        let manager = env
            .call_method(
                &activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[jni::objects::JValue::Object(&service)],
            )?
            .l()?;
        if manager.is_null() {
            return Ok(String::new());
        }
        let clip = env
            .call_method(
                &manager,
                "getPrimaryClip",
                "()Landroid/content/ClipData;",
                &[],
            )?
            .l()?;
        if clip.is_null() {
            return Ok(String::new());
        }
        let item = env
            .call_method(
                &clip,
                "getItemAt",
                "(I)Landroid/content/ClipData$Item;",
                &[jni::objects::JValue::Int(0)],
            )?
            .l()?;
        if item.is_null() {
            return Ok(String::new());
        }
        let text = env
            .call_method(&item, "getText", "()Ljava/lang/CharSequence;", &[])?
            .l()?;
        if text.is_null() {
            return Ok(String::new());
        }
        let string = env
            .call_method(&text, "toString", "()Ljava/lang/String;", &[])?
            .l()?;
        let string = jni::objects::JString::from(string);
        Ok(env.get_string(&string)?.into())
    })();
    std::mem::forget(activity);
    match result {
        Ok(text) => Ok(text),
        Err(err) => {
            log::warn!("failed to read clipboard: {err}");
            let _ = env.exception_clear();
            Err("读取剪贴板失败".to_owned())
        }
    }
}

fn finish_activity(app: &AndroidApp) -> bool {
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }) else {
        return false;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        return false;
    };
    let activity = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr().cast()) };
    let finished = env.call_method(&activity, "finish", "()V", &[]).is_ok();
    std::mem::forget(activity);
    finished
}

fn mix(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let a = a.to_array();
    let b = b.to_array();
    egui::Color32::from_rgb(
        (a[0] as f32 * (1.0 - t) + b[0] as f32 * t) as u8,
        (a[1] as f32 * (1.0 - t) + b[1] as f32 * t) as u8,
        (a[2] as f32 * (1.0 - t) + b[2] as f32 * t) as u8,
    )
}

fn with_alpha(color: egui::Color32, alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

fn apply_visuals(ctx: &egui::Context, p: &Palette) {
    let mut visuals = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = p.page;
    visuals.window_fill = p.page;
    visuals.faint_bg_color = p.tone;
    visuals.extreme_bg_color = p.tone;
    visuals.override_text_color = Some(p.on_page);
    visuals.selection.bg_fill = p.primary;
    visuals.selection.stroke = egui::Stroke::new(1.0, p.on_primary);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, p.on_page_variant);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, p.on_page);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, p.on_page);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, p.on_page);
    visuals.widgets.inactive.bg_fill = p.tone;
    visuals.widgets.hovered.bg_fill = mix(p.tone, p.on_page, 0.06);
    visuals.widgets.active.bg_fill = mix(p.tone, p.on_page, 0.10);
    ctx.set_visuals(visuals);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Profiles,
    Settings,
}

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Tab::Dashboard => "概览",
            Tab::Profiles => "配置",
            Tab::Settings => "设置",
        }
    }
}

#[derive(Clone, Copy)]
enum ChipTone {
    Idle,
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    tx: u64,
    rx: u64,
}

#[derive(Clone, Default)]
struct Speeds {
    up: VecDeque<f64>,
    down: VecDeque<f64>,
    sample: Option<Sample>,
}

impl Speeds {
    fn update(&mut self, stats: Option<&Stats>) {
        const MAX: usize = 24;
        match stats {
            Some(stats) => {
                let now = Instant::now();
                if let Some(prev) = &self.sample {
                    let dt = now.duration_since(prev.at).as_secs_f64().max(0.2);
                    self.up
                        .push_back(stats.tx.saturating_sub(prev.tx) as f64 / dt);
                    self.down
                        .push_back(stats.rx.saturating_sub(prev.rx) as f64 / dt);
                    while self.up.len() > MAX {
                        self.up.pop_front();
                    }
                    while self.down.len() > MAX {
                        self.down.pop_front();
                    }
                }
                self.sample = Some(Sample {
                    at: now,
                    tx: stats.tx,
                    rx: stats.rx,
                });
            }
            None => {
                if self.sample.take().is_some() {
                    self.up.push_back(0.0);
                    self.down.push_back(0.0);
                    while self.up.len() > MAX {
                        self.up.pop_front();
                    }
                    while self.down.len() > MAX {
                        self.down.pop_front();
                    }
                }
            }
        }
    }
}

struct Sb4aApp {
    tx: Sender<CmdResult>,
    rx: Receiver<CmdResult>,
    ip_tx: Sender<(u64, CmdResult)>,
    ip_rx: Receiver<(u64, CmdResult)>,
    ip_seq: u64,
    ip_pending: bool,
    ip: Option<IpInfo>,
    ip_failed: bool,
    last_ip_refresh: Instant,
    pending: Option<Pending>,
    quiet: bool,
    queued_action: Option<UiAction>,
    status: Option<State>,
    core_mem: Option<CoreMem>,
    autostart: bool,
    logs: String,
    last_error: Option<String>,
    started: bool,
    refresh_logs_next: bool,
    refresh_profiles_next: bool,
    last_refresh: Instant,
    theme: egui::Theme,
    android_app: AndroidApp,
    top_extra: f32,
    safe_bottom: f32,
    left_extra: f32,
    right_extra: f32,
    chrome_ready: bool,
    tab: Tab,
    show_logs: bool,
    show_import: bool,
    show_nodes: bool,
    show_group: Option<String>,
    profiles: Vec<Profile>,
    profiles_error: Option<String>,
    subscriptions: Vec<Subscription>,
    subs_error: Option<String>,
    subs_notice: Option<String>,
    show_subs: bool,
    show_sub: Option<String>,
    show_sub_add: bool,
    sub_name: String,
    sub_url: String,
    sub_remove_confirm: bool,
    rulesets: Vec<RulesetInfo>,
    rulesets_error: Option<String>,
    rulesets_notice: Option<String>,
    show_rulesets: bool,
    export_files: Vec<ExportFile>,
    exports_error: Option<String>,
    refresh_exports_next: bool,
    share: Option<ShareInfo>,
    share_error: Option<String>,
    share_error_sticky: bool,
    share_error_target: Option<bool>,
    share_notice: Option<String>,
    refresh_share_next: bool,
    last_share_refresh: Instant,
    nodes: Vec<Node>,
    groups: Vec<Group>,
    delays: HashMap<String, Option<u64>>,
    nodes_error: Option<String>,
    import_text: String,
    import_error: Option<String>,
    notice: Option<String>,
    speeds: Speeds,
}

impl Sb4aApp {
    fn new(cc: &eframe::CreationContext<'_>, android_app: AndroidApp) -> Self {
        add_fonts(&cc.egui_ctx);
        let theme = cc.egui_ctx.theme();
        apply_visuals(&cc.egui_ctx, &Palette::for_theme(theme));

        let (tx, rx) = mpsc::channel();
        let (ip_tx, ip_rx) = mpsc::channel();
        let mut app = Self {
            tx,
            rx,
            ip_tx,
            ip_rx,
            ip_seq: 0,
            ip_pending: false,
            ip: None,
            ip_failed: false,
            last_ip_refresh: Instant::now(),
            pending: None,
            quiet: false,
            queued_action: None,
            status: None,
            core_mem: None,
            autostart: false,
            logs: String::new(),
            last_error: None,
            started: false,
            refresh_logs_next: true,
            refresh_profiles_next: false,
            last_refresh: Instant::now(),
            theme,
            android_app,
            top_extra: 0.0,
            safe_bottom: 0.0,
            left_extra: 0.0,
            right_extra: 0.0,
            chrome_ready: false,
            tab: Tab::Dashboard,
            show_logs: false,
            show_import: false,
            show_nodes: false,
            show_group: None,
            profiles: Vec::new(),
            profiles_error: None,
            subscriptions: Vec::new(),
            subs_error: None,
            subs_notice: None,
            show_subs: false,
            show_sub: None,
            show_sub_add: false,
            sub_name: String::new(),
            sub_url: String::new(),
            sub_remove_confirm: false,
            rulesets: Vec::new(),
            rulesets_error: None,
            rulesets_notice: None,
            show_rulesets: false,
            export_files: Vec::new(),
            exports_error: None,
            refresh_exports_next: false,
            share: None,
            share_error: None,
            share_error_sticky: false,
            share_error_target: None,
            share_notice: None,
            refresh_share_next: false,
            last_share_refresh: Instant::now(),
            nodes: Vec::new(),
            groups: Vec::new(),
            delays: HashMap::new(),
            nodes_error: None,
            import_text: String::new(),
            import_error: None,
            notice: None,
            speeds: Speeds::default(),
        };
        app.chrome_ready = app.apply_chrome(&cc.egui_ctx);
        app
    }

    /// Read the window insets and system-bar appearance independently of the
    /// CLI. A denied root or a failed status must not cost the dock its
    /// navigation-bar inset.
    fn apply_chrome(&mut self, ctx: &egui::Context) -> bool {
        let Some(insets) =
            update_system_chrome(&self.android_app, ctx.theme() == egui::Theme::Light)
        else {
            return false;
        };
        let ppp = ctx.pixels_per_point();
        self.top_extra = (insets.top / ppp - 28.0).max(0.0);
        self.safe_bottom = insets.bottom / ppp;
        self.left_extra = insets.left / ppp;
        self.right_extra = insets.right / ppp;
        true
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        let theme = ctx.theme();
        if theme != self.theme {
            self.theme = theme;
            apply_visuals(ctx, &Palette::for_theme(theme));
            self.chrome_ready = self.apply_chrome(ctx);
        }
    }

    fn read_clipboard(&mut self) {
        self.import_error = None;
        match clipboard_text(&self.android_app) {
            Ok(text) if text.trim().is_empty() => {
                self.import_text = String::new();
            }
            Ok(text) if text.len() > MAX_IMPORT_BYTES => {
                self.import_text = String::new();
                self.import_error = Some("配置超过 8 MB，模块无法导入".to_owned());
            }
            Ok(text) => self.import_text = text,
            Err(err) => {
                self.import_text = String::new();
                self.import_error = Some(err);
            }
        }
    }

    fn clear_import(&mut self) {
        self.show_import = false;
        self.import_text = String::new();
        self.import_error = None;
        self.export_files.clear();
        self.exports_error = None;
        self.refresh_exports_next = false;
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.poll_ip();
        if self.refresh_exports_next && self.pending.is_none() {
            self.refresh_exports_next = false;
            if self.show_import {
                self.refresh_exports(ctx);
            }
        }
        if self.refresh_share_next && self.pending.is_none() {
            self.refresh_share_next = false;
            if self.tab == Tab::Settings {
                self.refresh_share(ctx, false);
            }
        }
        let recv = match self.rx.try_recv() {
            Ok(result) => Some(Ok(result)),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(())),
        };
        let Some(recv) = recv else {
            return;
        };
        let Some(pending) = self.pending.take() else {
            return;
        };
        self.quiet = false;
        self.last_refresh = Instant::now();
        match recv {
            Ok(result) => self.handle_result(ctx, pending, result),
            Err(()) => self.last_error = Some("后台任务异常退出".to_owned()),
        }
        if let Some(action) = self.queued_action.take() {
            self.do_action(ctx, action);
        }
    }

    fn accept_state(&mut self, result: &CmdResult) {
        if let Ok(envelope) = serde_json::from_str::<Envelope>(result.stdout.trim()) {
            if envelope.ok {
                if let Some(state) = envelope.state {
                    self.speeds.update(state.stats.as_ref());
                    self.status = Some(state);
                    self.core_mem = None;
                }
            }
        }
    }

    fn handle_result(&mut self, ctx: &egui::Context, pending: Pending, result: CmdResult) {
        match pending {
            Pending::Status => {
                if !result.success && result.stdout.trim().is_empty() {
                    self.last_error = Some(error_text(&result));
                    return;
                }
                match parse_status(&result.stdout) {
                    Ok((envelope, autostart, night, core_mem)) => {
                        if let Some(night) = night {
                            let theme = if night {
                                egui::Theme::Dark
                            } else {
                                egui::Theme::Light
                            };
                            if ctx.theme() != theme {
                                ctx.set_theme(if night {
                                    egui::ThemePreference::Dark
                                } else {
                                    egui::ThemePreference::Light
                                });
                            }
                        }
                        self.chrome_ready = self.apply_chrome(ctx);
                        let Envelope { ok, error, state } = envelope;
                        self.autostart = autostart;
                        self.core_mem = core_mem;
                        self.speeds
                            .update(state.as_ref().and_then(|s| s.stats.as_ref()));
                        if ok {
                            self.status = state;
                            self.last_error = None;
                        } else {
                            if let Some(state) = state {
                                self.status = Some(state);
                            }
                            self.last_error = Some(
                                error
                                    .map(|code| unknown_error_text(&code, "状态读取失败"))
                                    .unwrap_or_else(|| "未知错误".to_owned()),
                            );
                        }
                        if self.refresh_logs_next {
                            self.refresh_logs_next = false;
                            self.spawn(ctx, Pending::Logs, LOG_CMD.to_owned());
                        }
                    }
                    Err(err) => self.last_error = Some(err),
                }
            }
            Pending::Logs => {
                if result.success {
                    self.logs = strip_ansi(&result.stdout);
                } else {
                    self.last_error = Some(error_text(&result));
                }
            }
            Pending::Profiles => {
                if result.success {
                    match parse_profiles(&result.stdout) {
                        Ok(profiles) => {
                            self.profiles = profiles;
                            self.profiles_error = None;
                        }
                        Err(err) => self.profiles_error = Some(err),
                    }
                } else {
                    self.profiles_error = Some(profile_error_text(&cli_error(&result)));
                }
            }
            Pending::Nodes => {
                if result.success {
                    match parse_nodes(&result.stdout) {
                        Ok((nodes, groups)) => {
                            self.nodes = nodes;
                            self.groups = groups;
                            self.nodes_error = None;
                            self.delays.clear();
                            if let Some(tag) = &self.show_group {
                                if !self.groups.iter().any(|group| &group.tag == tag) {
                                    self.show_group = None;
                                }
                            }
                            if !self.nodes.is_empty() {
                                self.spawn(ctx, Pending::Delay, format!("{SB4A} delay"));
                            }
                        }
                        Err(err) => self.nodes_error = Some(err),
                    }
                } else {
                    self.nodes_error = Some(nodes_error_text(&cli_error(&result)));
                }
            }
            Pending::Select => {
                if result.success {
                    if let Ok(selected) =
                        serde_json::from_str::<SelectPayload>(result.stdout.trim())
                    {
                        if let Some(group) = self
                            .groups
                            .iter_mut()
                            .find(|group| group.tag == selected.group)
                        {
                            group.now = selected.now;
                        }
                        self.nodes_error = None;
                        self.refresh_ip(ctx);
                    } else {
                        self.nodes_error = Some("节点切换结果解析失败".to_owned());
                    }
                } else {
                    self.nodes_error = Some(select_error_text(&cli_error(&result)));
                }
            }
            Pending::Delay => {
                if result.success {
                    match parse_delays(&result.stdout) {
                        Ok(delays) => {
                            self.delays = delays;
                            self.nodes_error = None;
                        }
                        Err(err) => self.nodes_error = Some(err),
                    }
                } else {
                    self.delays.clear();
                    self.nodes_error = Some(nodes_error_text(&cli_error(&result)));
                }
            }
            Pending::Subscriptions => {
                if result.success {
                    match parse_subscriptions(&result.stdout) {
                        Ok(subscriptions) => {
                            self.subscriptions = subscriptions;
                            self.subs_error = None;
                            if self.show_sub.as_ref().is_some_and(|name| {
                                !self.subscriptions.iter().any(|sub| &sub.name == name)
                            }) {
                                self.show_sub = None;
                            }
                        }
                        Err(err) => self.subs_error = Some(err),
                    }
                } else {
                    self.subs_error = Some(subscription_error_text(&cli_error(&result)));
                }
                if self.refresh_profiles_next {
                    self.refresh_profiles_next = false;
                    self.refresh_profiles(ctx);
                }
            }
            Pending::SubUpdate | Pending::SubUpdateAll => {
                let mut updated = result.success;
                let mut failures = Vec::new();
                if result.success && matches!(pending, Pending::SubUpdateAll) {
                    if let Ok(summary) =
                        serde_json::from_str::<SubUpdateAllPayload>(result.stdout.trim())
                    {
                        updated = summary.failed.is_empty();
                        failures = summary.failed;
                    }
                }
                self.refresh_profiles_next = true;
                self.refresh_subscriptions(ctx);
                if updated {
                    self.subs_error = None;
                    self.subs_notice = Some("订阅已更新".to_owned());
                    self.notice = None;
                } else if let Some(failure) = failures.first() {
                    self.subs_error = Some(subscription_error_text(&failure.error));
                } else {
                    self.subs_error = Some(subscription_error_text(&cli_error(&result)));
                }
                // An active subscription restarts the core on update.
                self.refresh_logs_next = true;
                self.refresh_ip(ctx);
                self.clear_nodes();
            }
            Pending::SubAdd => {
                if result.success {
                    self.subs_error = None;
                    self.subs_notice = Some("订阅已添加".to_owned());
                    self.show_sub_add = false;
                    self.show_subs = true;
                    self.sub_name.clear();
                    self.sub_url.clear();
                    self.refresh_profiles_next = true;
                    self.refresh_subscriptions(ctx);
                } else {
                    self.subs_error = Some(subscription_error_text(&cli_error(&result)));
                    self.refresh_profiles_next = true;
                    self.refresh_subscriptions(ctx);
                }
            }
            Pending::SubRemove => {
                if result.success {
                    self.subs_error = None;
                    self.subs_notice = Some("订阅已删除".to_owned());
                    self.show_sub = None;
                    self.show_subs = true;
                    self.refresh_profiles_next = true;
                    self.refresh_subscriptions(ctx);
                } else {
                    self.subs_error = Some(subscription_error_text(&cli_error(&result)));
                }
            }
            Pending::SwitchProfile => {
                if result.success {
                    self.last_error = None;
                    self.notice = Some("已切换配置".to_owned());
                    self.profiles_error = None;
                    self.subs_error = None;
                    self.accept_state(&result);
                    self.sub_remove_confirm = false;
                    let current = self
                        .status
                        .as_ref()
                        .map(|state| state.revision.as_str())
                        .unwrap_or_default();
                    for sub in &mut self.subscriptions {
                        sub.active = !sub.revision.is_empty() && sub.revision == current;
                    }
                    self.refresh_logs_next = true;
                    self.refresh_profiles(ctx);
                    self.refresh_ip(ctx);
                    self.clear_nodes();
                } else {
                    let text = profile_error_text(&cli_error(&result));
                    self.profiles_error = Some(text.clone());
                    self.subs_error = Some(text);
                }
            }
            Pending::Import => {
                if result.success {
                    self.finish_import(ctx, &result);
                } else {
                    self.import_error = Some(import_error_text(&cli_error(&result)));
                }
            }
            Pending::ImportFile => {
                if result.success {
                    self.finish_import(ctx, &result);
                } else {
                    self.exports_error = Some(import_error_text(&cli_error(&result)));
                }
            }
            Pending::Exports => {
                if result.success {
                    match parse_exports(&result.stdout) {
                        Ok(files) => {
                            self.export_files = files;
                            self.exports_error = None;
                        }
                        Err(err) => self.exports_error = Some(err),
                    }
                } else {
                    self.exports_error = Some(export_error_text(&cli_error(&result)));
                }
            }
            Pending::Export => {
                if result.success {
                    self.last_error = None;
                    let name = serde_json::from_str::<serde_json::Value>(result.stdout.trim())
                        .ok()
                        .and_then(|value| {
                            value
                                .get("name")
                                .and_then(|name| name.as_str())
                                .map(str::to_owned)
                        });
                    self.notice = Some(match name {
                        Some(name) => format!("已导出 · {name}"),
                        None => "配置已导出到 Download/sb4a".to_owned(),
                    });
                } else {
                    self.last_error = Some(export_error_text(&cli_error(&result)));
                }
            }
            Pending::ShareStatus => {
                self.last_share_refresh = Instant::now();
                if result.success {
                    match parse_share(&result.stdout) {
                        Ok(share) => {
                            if self
                                .share
                                .as_ref()
                                .is_some_and(|current| current.enabled != share.enabled)
                            {
                                self.share_notice = None;
                            }
                            self.share = Some(share.clone());
                            if self.share_error_sticky {
                                // A rollback leaves the old state; keep the
                                // error. If the desired state did land, the
                                // failure no longer describes the state.
                                if self.share_error_target == Some(share.enabled) {
                                    self.clear_share_error();
                                }
                            } else {
                                self.clear_share_error();
                            }
                        }
                        Err(err) => {
                            if !self.share_error_sticky {
                                self.share_error = Some(err);
                            }
                        }
                    }
                } else if !self.share_error_sticky {
                    self.share_error = Some(share_error_text(&cli_error(&result)));
                }
            }
            Pending::Share(enabled) => {
                self.last_share_refresh = Instant::now();
                if result.success {
                    self.clear_share_error();
                    self.share_notice = Some(if enabled {
                        "热点共享已开启".to_owned()
                    } else {
                        "热点共享已关闭".to_owned()
                    });
                    if let Some(share) = &mut self.share {
                        share.enabled = enabled;
                    }
                    self.refresh_ip(ctx);
                    self.refresh_share(ctx, false);
                } else {
                    let code = cli_error(&result);
                    self.share_error = Some(share_error_text(&code));
                    self.share_error_sticky = !share_error_transient(&code);
                    self.share_error_target = Some(enabled);
                    self.refresh_share(ctx, false);
                }
            }
            Pending::ShareRefresh => {
                self.last_share_refresh = Instant::now();
                if result.success {
                    self.clear_share_error();
                    self.share_notice = Some("共享规则已重新应用".to_owned());
                } else {
                    let code = cli_error(&result);
                    self.share_error = Some(share_error_text(&code));
                    self.share_error_sticky = !share_error_transient(&code);
                    self.share_error_target = None;
                }
                self.refresh_status(ctx);
            }
            Pending::Rulesets => {
                if result.success {
                    match parse_rulesets(&result.stdout) {
                        Ok(rulesets) => {
                            self.rulesets = rulesets;
                            self.rulesets_error = None;
                        }
                        Err(err) => self.rulesets_error = Some(err),
                    }
                } else {
                    self.rulesets_error = Some(ruleset_error_text(&cli_error(&result)));
                }
            }
            Pending::Ruleset => {
                if result.success {
                    self.last_error = None;
                    self.rulesets_error = None;
                    let running = self
                        .status
                        .as_ref()
                        .is_some_and(|state| state.phase == "connected");
                    let message = if running {
                        "规则集已更新，重启核心后生效"
                    } else {
                        "规则集已更新"
                    };
                    self.notice = Some(message.to_owned());
                    self.rulesets_notice = Some(message.to_owned());
                    self.refresh_rulesets(ctx);
                } else {
                    let text = ruleset_error_text(&cli_error(&result));
                    self.last_error = Some(text.clone());
                    self.rulesets_error = Some(text);
                }
            }
            Pending::Start | Pending::Stop | Pending::Restart => {
                if result.success {
                    self.last_error = None;
                    self.refresh_logs_next = true;
                    self.refresh_status(ctx);
                    self.refresh_ip(ctx);
                } else {
                    self.last_error = Some(control_error_text(&cli_error(&result)));
                }
            }
            Pending::Autostart(on) => {
                if result.success {
                    self.last_error = None;
                    self.refresh_logs_next = true;
                    self.refresh_status(ctx);
                } else {
                    self.autostart = !on;
                    self.last_error = Some(control_error_text(&cli_error(&result)));
                }
            }
        }
    }

    fn spawn(&mut self, ctx: &egui::Context, pending: Pending, cmd: String) {
        self.spawn_with_input(ctx, pending, cmd, None, false);
    }

    fn spawn_with_input(
        &mut self,
        ctx: &egui::Context,
        pending: Pending,
        cmd: String,
        input: Option<Vec<u8>>,
        quiet: bool,
    ) {
        if self.pending.is_some() {
            return;
        }
        self.pending = Some(pending);
        self.quiet = quiet;
        self.last_refresh = Instant::now();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = run_su_with_input(&cmd, input);
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn refresh_status(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Status, STATUS_CMD.to_owned());
    }

    fn refresh_profiles(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Profiles, format!("{SB4A} config list"));
    }

    fn refresh_nodes(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Nodes, format!("{SB4A} nodes"));
    }

    fn refresh_subscriptions(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Subscriptions, format!("{SB4A} sub list"));
    }

    fn refresh_rulesets(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Rulesets, format!("{SB4A} ruleset status"));
    }

    fn refresh_exports(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Exports, format!("{SB4A} config exports"));
    }

    fn refresh_share(&mut self, ctx: &egui::Context, quiet: bool) {
        self.spawn_with_input(
            ctx,
            Pending::ShareStatus,
            format!("{SB4A} share status"),
            None,
            quiet,
        );
    }

    fn clear_share_error(&mut self) {
        self.share_error = None;
        self.share_error_sticky = false;
        self.share_error_target = None;
    }

    fn finish_import(&mut self, ctx: &egui::Context, result: &CmdResult) {
        self.last_error = None;
        self.notice = Some("配置已导入".to_owned());
        self.accept_state(result);
        self.import_text = String::new();
        self.import_error = None;
        self.export_files.clear();
        self.exports_error = None;
        self.show_import = false;
        self.tab = Tab::Profiles;
        self.refresh_logs_next = true;
        self.refresh_profiles(ctx);
        self.refresh_ip(ctx);
        self.clear_nodes();
    }

    fn clear_subs(&mut self) {
        self.show_subs = false;
        self.show_sub = None;
        self.show_sub_add = false;
        self.subs_error = None;
        self.subs_notice = None;
        self.sub_name.clear();
        self.sub_url.clear();
    }

    fn clear_nodes(&mut self) {
        self.show_nodes = false;
        self.show_group = None;
        self.nodes.clear();
        self.groups.clear();
        self.delays.clear();
        self.nodes_error = None;
    }

    /// The exit IP lives outside the serialized command slot: the lookup can
    /// take seconds and must never block start/stop. Each request carries a
    /// sequence number so an older answer cannot overwrite a newer one.
    fn refresh_ip(&mut self, ctx: &egui::Context) {
        self.ip_seq += 1;
        let seq = self.ip_seq;
        self.ip_pending = true;
        self.ip_failed = false;
        self.last_ip_refresh = Instant::now();
        let tx = self.ip_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = run_su_with_input(&format!("{SB4A} ip"), None);
            let _ = tx.send((seq, result));
            ctx.request_repaint();
        });
    }

    fn poll_ip(&mut self) {
        loop {
            match self.ip_rx.try_recv() {
                Ok((seq, result)) => {
                    if seq != self.ip_seq {
                        continue;
                    }
                    self.ip_pending = false;
                    if result.success {
                        if let Ok(info) = serde_json::from_str::<IpInfo>(result.stdout.trim()) {
                            if !info.ip.is_empty() {
                                self.ip = Some(info);
                                self.ip_failed = false;
                                continue;
                            }
                        }
                    }
                    self.ip = None;
                    self.ip_failed = true;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.ip_pending = false;
                    self.ip = None;
                    self.ip_failed = true;
                    return;
                }
            }
        }
    }

    fn sub_page_open(&self) -> bool {
        self.show_logs
            || self.show_rulesets
            || self.show_import
            || self.show_nodes
            || self.show_group.is_some()
            || self.show_subs
            || self.show_sub.is_some()
            || self.show_sub_add
    }

    fn do_action(&mut self, ctx: &egui::Context, action: UiAction) {
        // A silent status poll must not swallow a tap: hold the action until
        // the poll returns, then run it against the fresh state.
        if self.quiet && self.pending.is_some() {
            self.queued_action = Some(action);
            return;
        }
        match action {
            UiAction::RefreshStatus => {
                self.refresh_logs_next = true;
                self.refresh_status(ctx);
                if self.tab == Tab::Dashboard {
                    self.refresh_ip(ctx);
                }
            }
            UiAction::RefreshLogs => self.spawn(ctx, Pending::Logs, LOG_CMD.to_owned()),
            UiAction::Start => self.spawn(ctx, Pending::Start, format!("{SB4A} start")),
            UiAction::Stop => self.spawn(ctx, Pending::Stop, format!("{SB4A} stop")),
            UiAction::Restart => self.spawn(ctx, Pending::Restart, format!("{SB4A} restart")),
            UiAction::Autostart(on) => {
                self.autostart = on;
                self.spawn(
                    ctx,
                    Pending::Autostart(on),
                    format!("{SB4A} autostart {}", if on { "on" } else { "off" }),
                );
            }
            UiAction::Tab(tab) => {
                if self.tab == tab {
                    match tab {
                        Tab::Settings => {
                            self.show_logs = false;
                            self.show_rulesets = false;
                            self.clear_share_error();
                            self.share_notice = None;
                            self.refresh_share_next = true;
                        }
                        Tab::Profiles => {
                            self.show_nodes = false;
                            self.show_group = None;
                            self.clear_import();
                            self.clear_subs();
                            self.notice = None;
                            self.refresh_profiles(ctx);
                        }
                        Tab::Dashboard => {}
                    }
                    return;
                }
                self.tab = tab;
                self.show_logs = false;
                self.show_rulesets = false;
                self.show_nodes = false;
                self.show_group = None;
                self.clear_import();
                self.clear_subs();
                self.notice = None;
                if tab == Tab::Settings {
                    self.clear_share_error();
                    self.share_notice = None;
                    self.refresh_share_next = true;
                }
                if tab == Tab::Profiles {
                    self.profiles_error = None;
                    if self.pending.is_none() {
                        self.refresh_profiles(ctx);
                    }
                }
            }
            UiAction::OpenLogs => {
                self.tab = Tab::Settings;
                self.show_logs = true;
                self.show_rulesets = false;
                self.show_nodes = false;
                self.show_group = None;
                self.clear_import();
                self.clear_subs();
                self.notice = None;
                if self.pending.is_none() {
                    self.spawn(ctx, Pending::Logs, LOG_CMD.to_owned());
                }
            }
            UiAction::OpenNodes => {
                self.tab = Tab::Profiles;
                self.show_logs = false;
                self.show_rulesets = false;
                self.clear_import();
                self.clear_subs();
                self.show_nodes = true;
                self.show_group = None;
                self.notice = None;
                self.nodes_error = None;
                if self.pending.is_none() {
                    self.refresh_nodes(ctx);
                }
            }
            UiAction::OpenGroup(tag) => {
                self.show_group = Some(tag);
                self.nodes_error = None;
            }
            UiAction::OpenSubs => {
                self.tab = Tab::Profiles;
                self.show_logs = false;
                self.show_rulesets = false;
                self.clear_import();
                self.show_nodes = false;
                self.show_group = None;
                self.show_subs = true;
                self.show_sub = None;
                self.show_sub_add = false;
                self.subs_error = None;
                self.subs_notice = None;
                self.notice = None;
                if self.pending.is_none() {
                    self.refresh_subscriptions(ctx);
                }
            }
            UiAction::RefreshSubs => {
                if self.pending.is_none() {
                    self.subs_error = None;
                    self.refresh_subscriptions(ctx);
                }
            }
            UiAction::OpenSubDetail(name) => {
                self.show_sub = Some(name);
                self.show_sub_add = false;
                self.sub_remove_confirm = false;
                self.subs_error = None;
            }
            UiAction::OpenSubAdd => {
                self.show_sub_add = true;
                self.show_sub = None;
                self.show_subs = true;
                self.sub_name.clear();
                self.sub_url.clear();
                self.subs_error = None;
            }
            UiAction::ReadSubClipboard => match clipboard_text(&self.android_app) {
                Ok(text) if text.trim().is_empty() => {
                    self.subs_error = Some("剪贴板没有文本".to_owned())
                }
                Ok(text) if text.len() > 2048 => {
                    self.subs_error = Some("链接过长，无法作为订阅地址".to_owned())
                }
                Ok(text) => {
                    self.sub_url = text.trim().to_owned();
                    self.subs_error = None;
                }
                Err(err) => self.subs_error = Some(err),
            },
            UiAction::AddSub => {
                if self.pending.is_none() {
                    let name = self.sub_name.trim();
                    let url = self.sub_url.trim();
                    if name.is_empty() {
                        self.subs_error = Some("请填写订阅名称".to_owned());
                    } else if name.chars().count() > 40 {
                        self.subs_error = Some("订阅名称最多 40 个字符".to_owned());
                    } else if !(url.starts_with("https://") || url.starts_with("http://")) {
                        self.subs_error = Some("订阅链接需以 http:// 或 https:// 开头".to_owned());
                    } else {
                        self.subs_error = None;
                        let input = serde_json::json!({ "name": name, "url": url })
                            .to_string()
                            .into_bytes();
                        self.spawn_with_input(
                            ctx,
                            Pending::SubAdd,
                            format!("{SB4A} sub add"),
                            Some(input),
                            false,
                        );
                    }
                }
            }
            UiAction::UpdateSub(name) => {
                if self.pending.is_none() {
                    self.sub_remove_confirm = false;
                    self.subs_error = None;
                    self.subs_notice = None;
                    self.spawn(
                        ctx,
                        Pending::SubUpdate,
                        format!("{SB4A} sub update {}", shell_quote(&name)),
                    );
                }
            }
            UiAction::UpdateAllSubs => {
                if self.pending.is_none() {
                    self.subs_error = None;
                    self.subs_notice = None;
                    self.spawn(ctx, Pending::SubUpdateAll, format!("{SB4A} sub update"));
                }
            }
            UiAction::ConfirmRemoveSub(_) => {
                self.sub_remove_confirm = true;
            }
            UiAction::RemoveSub(name) => {
                if self.pending.is_none() {
                    self.subs_error = None;
                    self.spawn(
                        ctx,
                        Pending::SubRemove,
                        format!("{SB4A} sub remove {}", shell_quote(&name)),
                    );
                }
            }
            UiAction::SelectNode { group, tag } => {
                if self.pending.is_none() && !group.is_empty() && !tag.is_empty() {
                    self.nodes_error = None;
                    let input = serde_json::json!({ "group": group, "tag": tag })
                        .to_string()
                        .into_bytes();
                    self.spawn_with_input(
                        ctx,
                        Pending::Select,
                        format!("{SB4A} node select"),
                        Some(input),
                        false,
                    );
                }
            }
            UiAction::RefreshNodes => {
                if self.pending.is_none() {
                    self.nodes_error = None;
                    self.refresh_nodes(ctx);
                }
            }
            UiAction::UseProfile(revision) => {
                let valid = revision.len() == 64
                    && revision
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
                if valid && self.pending.is_none() {
                    self.notice = None;
                    self.spawn(
                        ctx,
                        Pending::SwitchProfile,
                        format!("{SB4A} config use {revision}"),
                    );
                }
            }
            UiAction::OpenImport => {
                self.tab = Tab::Profiles;
                self.show_logs = false;
                self.show_rulesets = false;
                self.show_nodes = false;
                self.show_group = None;
                self.clear_subs();
                self.show_import = true;
                self.notice = None;
                self.refresh_exports_next = true;
                self.read_clipboard();
            }
            UiAction::ReadClipboard => self.read_clipboard(),
            UiAction::ImportFile(name) => {
                if self.pending.is_none() && name.ends_with(".json") {
                    self.exports_error = None;
                    self.notice = None;
                    let input = serde_json::json!({ "name": name }).to_string().into_bytes();
                    self.spawn_with_input(
                        ctx,
                        Pending::ImportFile,
                        format!("{SB4A} config import --file"),
                        Some(input),
                        false,
                    );
                }
            }
            UiAction::ExportConfig => {
                if self.pending.is_none() {
                    self.notice = None;
                    self.spawn(ctx, Pending::Export, format!("{SB4A} config export --save"));
                }
            }
            UiAction::RefreshSettings => {
                if self.pending.is_none() {
                    self.clear_share_error();
                    self.share_notice = None;
                    self.refresh_share_next = true;
                    self.refresh_status(ctx);
                }
            }
            UiAction::SetShare(enabled) => {
                if self.pending.is_none() {
                    self.clear_share_error();
                    self.share_notice = None;
                    self.spawn(
                        ctx,
                        Pending::Share(enabled),
                        format!("{SB4A} share {}", if enabled { "on" } else { "off" }),
                    );
                }
            }
            UiAction::RefreshShareRouting => {
                if self.pending.is_none() {
                    self.clear_share_error();
                    self.share_notice = None;
                    self.spawn(ctx, Pending::ShareRefresh, format!("{SB4A} share refresh"));
                }
            }
            UiAction::ImportConfig => {
                if self.pending.is_none() && !self.import_text.is_empty() {
                    self.import_error = None;
                    self.notice = None;
                    let input = self.import_text.as_bytes().to_vec();
                    self.spawn_with_input(
                        ctx,
                        Pending::Import,
                        format!("{SB4A} config import"),
                        Some(input),
                        false,
                    );
                }
            }
            UiAction::OpenRulesets => {
                self.tab = Tab::Settings;
                self.show_logs = false;
                self.show_rulesets = true;
                self.rulesets_error = None;
                self.rulesets_notice = None;
                self.notice = None;
                if self.pending.is_none() {
                    self.refresh_rulesets(ctx);
                }
            }
            UiAction::RefreshRulesets => {
                if self.pending.is_none() {
                    self.rulesets_error = None;
                    self.refresh_rulesets(ctx);
                }
            }
            UiAction::UpdateRulesets => {
                if self.pending.is_none() {
                    self.notice = None;
                    self.rulesets_error = None;
                    self.rulesets_notice = None;
                    self.spawn(ctx, Pending::Ruleset, format!("{SB4A} ruleset update"));
                }
            }
            UiAction::Back => {
                if self.show_sub_add {
                    self.show_sub_add = false;
                    self.subs_error = None;
                } else if self.show_sub.is_some() {
                    self.show_sub = None;
                    self.sub_remove_confirm = false;
                    self.subs_error = None;
                } else if self.show_subs {
                    self.show_subs = false;
                    self.subs_error = None;
                    self.subs_notice = None;
                } else if self.show_group.is_some() {
                    self.show_group = None;
                } else if self.show_import {
                    self.clear_import();
                } else if self.show_nodes {
                    self.show_nodes = false;
                } else if self.show_rulesets {
                    self.show_rulesets = false;
                } else {
                    self.show_logs = false;
                }
            }
        }
    }
}

impl App for Sb4aApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut Frame) {
        self.poll(ui.ctx());
        self.sync_theme(ui.ctx());
        if ui.input(|i| i.key_pressed(egui::Key::BrowserBack)) {
            if egui::containers::Popup::is_any_open(ui.ctx()) {
                egui::containers::Popup::close_all(ui.ctx());
            } else if self.sub_page_open() {
                self.do_action(ui.ctx(), UiAction::Back);
            } else {
                // winit consumes the Android back key, so ViewportCommand::Close
                // alone never reaches the native activity. Finish it and exit the
                // process: winit's Android loop cannot be recreated in the same
                // process if the launcher starts the app again.
                let _ = finish_activity(&self.android_app);
                std::process::exit(0);
            }
        }
        if !self.chrome_ready {
            self.chrome_ready = self.apply_chrome(ui.ctx());
        }

        if !self.started {
            self.started = true;
            self.refresh_logs_next = true;
            self.refresh_status(ui.ctx());
            self.refresh_ip(ui.ctx());
        }
        if self.pending.is_none() && self.last_refresh.elapsed() >= REFRESH_EVERY {
            self.last_refresh = Instant::now();
            self.spawn_with_input(ui.ctx(), Pending::Status, STATUS_CMD.to_owned(), None, true);
        }
        if self.tab == Tab::Settings
            && self.pending.is_none()
            && self.last_share_refresh.elapsed() >= SHARE_REFRESH_EVERY
        {
            self.refresh_share(ui.ctx(), true);
        }
        if !self.ip_pending && self.last_ip_refresh.elapsed() >= IP_REFRESH_EVERY {
            self.refresh_ip(ui.ctx());
        }
        if self.pending.is_some() && !self.quiet {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }

        let p = Palette::for_theme(ui.ctx().theme());
        let busy_flag = self.pending.is_some() && !self.quiet;
        let status = self.status.clone();
        let core_mem = self.core_mem;
        let speeds = self.speeds.clone();
        let error = self.last_error.clone();
        let logs = self.logs.clone();
        let autostart = self.autostart;
        let tab = self.tab;
        let show_logs = self.show_logs;
        let show_rulesets = self.show_rulesets;
        let show_import = self.show_import;
        let show_nodes = self.show_nodes;
        let profiles = self.profiles.clone();
        let profiles_error = self.profiles_error.clone();
        let loading_profiles = self.pending == Some(Pending::Profiles);
        let nodes = self.nodes.clone();
        let groups = self.groups.clone();
        let delays = self.delays.clone();
        let nodes_error = self.nodes_error.clone();
        let loading_nodes = self.pending == Some(Pending::Nodes);
        let testing_nodes = self.pending == Some(Pending::Delay);
        let show_group = self.show_group.clone();
        let share = self.share.clone();
        let share_error = self.share_error.clone();
        let share_notice = self.share_notice.clone();
        let loading_share = self.pending == Some(Pending::ShareStatus) && !self.quiet;
        let toggling_share = matches!(self.pending, Some(Pending::Share(_)));
        let refreshing_share = self.pending == Some(Pending::ShareRefresh);
        let rulesets = self.rulesets.clone();
        let rulesets_error = self.rulesets_error.clone();
        let rulesets_notice = self.rulesets_notice.clone();
        let loading_rulesets = self.pending == Some(Pending::Rulesets);
        let show_subs = self.show_subs;
        let show_sub = self.show_sub.clone();
        let show_sub_add = self.show_sub_add;
        let subscriptions = self.subscriptions.clone();
        let subs_error = self.subs_error.clone();
        let subs_notice = self.subs_notice.clone();
        let mut sub_name = self.sub_name.clone();
        let mut sub_url = self.sub_url.clone();
        let sub_remove_confirm = self.sub_remove_confirm;
        let loading_subs = self.pending == Some(Pending::Subscriptions);
        let updating_subs = matches!(
            self.pending,
            Some(Pending::SubUpdate) | Some(Pending::SubUpdateAll)
        );
        let active_group = show_group
            .as_ref()
            .and_then(|tag| groups.iter().find(|group| &group.tag == tag))
            .cloned();
        let active_sub = show_sub
            .as_ref()
            .and_then(|name| subscriptions.iter().find(|sub| &sub.name == name))
            .cloned();
        let ip = self.ip.clone();
        let ip_pending = self.ip_pending;
        let ip_failed = self.ip_failed;
        let import_len = self.import_text.len();
        let import_error = self.import_error.clone();
        let export_files = self.export_files.clone();
        let exports_error = self.exports_error.clone();
        let loading_exports = self.pending == Some(Pending::Exports);
        let notice = self.notice.clone();
        let importing = self.pending == Some(Pending::Import);
        let updating_rulesets = self.pending == Some(Pending::Ruleset);
        let top_space = 28.0 + self.top_extra;
        let margin_left = (16.0 + self.left_extra).round() as i8;
        let margin_right = (16.0 + self.right_extra).round() as i8;
        let safe_bottom = self.safe_bottom;
        let left_extra = self.left_extra;
        let right_extra = self.right_extra;
        let mut action: Option<UiAction> = None;

        egui::Panel::bottom("dock")
            .show_separator_line(false)
            .exact_size(DOCK_HEIGHT + DOCK_TOP + DOCK_BOTTOM + safe_bottom)
            .frame(egui::Frame::NONE.fill(p.page))
            .show(ui, |ui| {
                nav_dock(
                    ui,
                    &p,
                    tab,
                    left_extra,
                    right_extra,
                    safe_bottom,
                    &mut action,
                );
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.page))
            .show(ui, |ui| {
                ui.add_space(top_space);
                egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: margin_left,
                        right: margin_right,
                        top: 6,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        app_bar(
                            ui,
                            &p,
                            tab,
                            show_logs,
                            show_rulesets,
                            show_import,
                            show_nodes,
                            show_subs,
                            show_sub.is_some(),
                            show_sub_add,
                            show_group.is_some(),
                            !busy_flag,
                            !profiles.is_empty(),
                            &mut action,
                        );
                        ui.add_space(4.0);
                        progress_bar(ui, &p, busy_flag);
                        match tab {
                            Tab::Dashboard => {
                                egui::ScrollArea::vertical()
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        if let Some(err) = &error {
                                            error_banner(ui, &p, err);
                                            ui.add_space(14.0);
                                        } else {
                                            ui.add_space(10.0);
                                        }
                                        status_card(
                                            ui,
                                            &p,
                                            status.as_ref(),
                                            core_mem,
                                            error.as_deref(),
                                            busy_flag,
                                            &mut action,
                                        );
                                        ui.add_space(14.0);
                                        traffic_card(
                                            ui,
                                            &p,
                                            status.as_ref().and_then(|s| s.stats.as_ref()),
                                            &speeds,
                                        );
                                        ui.add_space(14.0);
                                        ip_row(
                                            ui,
                                            &p,
                                            ip.as_ref(),
                                            ip_pending,
                                            ip_failed,
                                            status
                                                .as_ref()
                                                .map_or("", |state| state.phase.as_str()),
                                        );
                                        ui.add_space(14.0);
                                        restart_card(ui, &p, !busy_flag, &mut action);
                                        ui.add_space(24.0);
                                    });
                            }
                            Tab::Profiles => {
                                if show_sub_add {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) = &subs_error {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            }
                                            subscription_add_page(
                                                ui,
                                                &p,
                                                &mut sub_name,
                                                &mut sub_url,
                                                !busy_flag,
                                                &mut action,
                                            );
                                            ui.add_space(24.0);
                                        });
                                } else if let Some(sub) = &active_sub {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) = &subs_error {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            }
                                            subscription_detail_page(
                                                ui,
                                                &p,
                                                sub,
                                                sub_remove_confirm,
                                                !busy_flag,
                                                updating_subs,
                                                &mut action,
                                            );
                                            ui.add_space(24.0);
                                        });
                                } else if show_subs {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) = &subs_error {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            } else if let Some(notice) = &subs_notice {
                                                success_banner(ui, &p, notice);
                                                ui.add_space(14.0);
                                            }
                                            subscriptions_page(
                                                ui,
                                                &p,
                                                &subscriptions,
                                                loading_subs,
                                                updating_subs,
                                                !busy_flag,
                                                &mut action,
                                            );
                                            ui.add_space(24.0);
                                        });
                                } else if show_import {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            import_card(
                                                ui,
                                                &p,
                                                import_len,
                                                import_error.as_deref(),
                                                !busy_flag,
                                                importing,
                                                &mut action,
                                            );
                                            exports_card(
                                                ui,
                                                &p,
                                                &export_files,
                                                exports_error.as_deref(),
                                                loading_exports,
                                                !busy_flag,
                                                &mut action,
                                            );
                                            ui.add_space(24.0);
                                        });
                                } else if let Some(group) = &active_group {
                                    group_page(
                                        ui,
                                        &p,
                                        group,
                                        &nodes,
                                        &delays,
                                        nodes_error.as_deref(),
                                        testing_nodes,
                                        !busy_flag,
                                        &mut action,
                                    );
                                } else if show_nodes {
                                    nodes_page(
                                        ui,
                                        &p,
                                        &nodes,
                                        &groups,
                                        &delays,
                                        nodes_error.as_deref(),
                                        loading_nodes,
                                        testing_nodes,
                                        &mut action,
                                    );
                                } else {
                                    profiles_page(
                                        ui,
                                        &p,
                                        &profiles,
                                        profiles_error.as_deref(),
                                        loading_profiles,
                                        notice.as_deref(),
                                        !busy_flag,
                                        &mut action,
                                    );
                                }
                            }
                            Tab::Settings => {
                                if show_rulesets {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) = &rulesets_error {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            } else if let Some(notice) = &rulesets_notice {
                                                success_banner(ui, &p, notice);
                                                ui.add_space(14.0);
                                            }
                                            rulesets_page(
                                                ui,
                                                &p,
                                                &rulesets,
                                                loading_rulesets,
                                                updating_rulesets,
                                                !busy_flag,
                                                &mut action,
                                            );
                                            ui.add_space(24.0);
                                        });
                                } else if show_logs {
                                    if let Some(err) = &error {
                                        error_banner(ui, &p, err);
                                        ui.add_space(14.0);
                                    }
                                    log_card(ui, &p, logs.as_str(), error.as_deref());
                                } else {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            let banner_error =
                                                share_error.as_deref().or(error.as_deref());
                                            let banner_notice =
                                                share_notice.as_deref().or(notice.as_deref());
                                            if let Some(err) = banner_error {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            } else if let Some(notice) = banner_notice {
                                                success_banner(ui, &p, notice);
                                                ui.add_space(14.0);
                                            } else {
                                                ui.add_space(10.0);
                                            }
                                            autostart_card(
                                                ui,
                                                &p,
                                                autostart,
                                                !busy_flag,
                                                &mut action,
                                            );
                                            ui.add_space(14.0);
                                            let share_on =
                                                share.as_ref().is_some_and(|share| share.enabled);
                                            let core_running = status
                                                .as_ref()
                                                .is_some_and(|state| state.phase == "connected");
                                            share_card(
                                                ui,
                                                &p,
                                                share.as_ref(),
                                                loading_share,
                                                toggling_share,
                                                core_running,
                                                !busy_flag,
                                                &mut action,
                                            );
                                            if share_on
                                                && core_running
                                                && share
                                                    .as_ref()
                                                    .is_some_and(|share| share.refresh)
                                            {
                                                ui.add_space(8.0);
                                                if full_button(
                                                    ui,
                                                    &p,
                                                    if refreshing_share {
                                                        "正在重新应用…"
                                                    } else {
                                                        "重新应用共享规则"
                                                    },
                                                    false,
                                                    !busy_flag,
                                                    "share-refresh",
                                                )
                                                .clicked()
                                                {
                                                    action = Some(UiAction::RefreshShareRouting);
                                                }
                                            }
                                            ui.add_space(14.0);
                                            rulesets_row(ui, &p, !busy_flag, &mut action);
                                            ui.add_space(14.0);
                                            logs_row(ui, &p, !busy_flag, &mut action);
                                            ui.add_space(14.0);
                                            about_card(ui, &p);
                                            ui.add_space(24.0);
                                        });
                                }
                            }
                        }
                    });
            });

        if sub_name != self.sub_name {
            self.sub_name = sub_name;
        }
        if sub_url != self.sub_url {
            self.sub_url = sub_url;
        }
        if let Some(action) = action {
            self.do_action(ui.ctx(), action);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Status,
    Logs,
    Profiles,
    Nodes,
    Delay,
    Select,
    Rulesets,
    Subscriptions,
    SubUpdate,
    SubUpdateAll,
    SubAdd,
    SubRemove,
    SwitchProfile,
    Import,
    ImportFile,
    Exports,
    Export,
    ShareStatus,
    Share(bool),
    ShareRefresh,
    Ruleset,
    Start,
    Stop,
    Restart,
    Autostart(bool),
}

enum UiAction {
    RefreshStatus,
    RefreshLogs,
    Start,
    Stop,
    Restart,
    Autostart(bool),
    Tab(Tab),
    OpenLogs,
    OpenNodes,
    RefreshNodes,
    OpenGroup(String),
    SelectNode { group: String, tag: String },
    UseProfile(String),
    OpenImport,
    OpenRulesets,
    RefreshRulesets,
    OpenSubs,
    RefreshSubs,
    OpenSubDetail(String),
    OpenSubAdd,
    ReadSubClipboard,
    AddSub,
    UpdateSub(String),
    UpdateAllSubs,
    ConfirmRemoveSub(String),
    RemoveSub(String),
    ReadClipboard,
    ImportConfig,
    ImportFile(String),
    ExportConfig,
    RefreshSettings,
    SetShare(bool),
    RefreshShareRouting,
    UpdateRulesets,
    Back,
}

fn soft_shadow(painter: &egui::Painter, rect: egui::Rect, radius: u8, p: &Palette) {
    let base = if p.dark { 9.0 } else { 3.5 };
    for i in (0..12).rev() {
        let t = i as f32 / 11.0;
        let grow = 1.0 + i as f32 * 1.25;
        let alpha = (base * (1.0 - t).powi(2) * 1.8).max(0.4) as u8;
        let r = rect.translate(egui::vec2(0.0, 5.0)).expand(grow);
        painter.rect_filled(
            r,
            egui::CornerRadius::same((radius as f32 + grow) as u8),
            egui::Color32::from_black_alpha(alpha),
        );
    }
}

fn card(ui: &mut egui::Ui, p: &Palette, height: f32) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    soft_shadow(ui.painter(), rect, RADIUS, p);
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(RADIUS), p.card);
    rect
}

fn dodecagon(painter: &egui::Painter, center: egui::Pos2, radius: f32, fill: egui::Color32) {
    let points: Vec<egui::Pos2> = (0..12)
        .map(|i| {
            let angle = i as f32 * std::f32::consts::TAU / 12.0 + 0.26;
            center + egui::vec2(radius * angle.cos(), radius * angle.sin())
        })
        .collect();
    painter.add(egui::Shape::convex_polygon(
        points,
        fill,
        egui::Stroke::NONE,
    ));
}

fn app_bar(
    ui: &mut egui::Ui,
    p: &Palette,
    tab: Tab,
    show_logs: bool,
    show_rulesets: bool,
    show_import: bool,
    show_nodes: bool,
    show_subs: bool,
    show_sub_detail: bool,
    show_sub_add: bool,
    show_group: bool,
    enabled: bool,
    has_profiles: bool,
    action: &mut Option<UiAction>,
) {
    let title = if show_sub_add {
        "添加订阅"
    } else if show_sub_detail {
        "订阅详情"
    } else if show_subs {
        "订阅"
    } else if show_import {
        "导入配置"
    } else if show_group {
        "代理组"
    } else if show_nodes {
        "节点延迟"
    } else if show_rulesets {
        "规则集"
    } else if show_logs {
        "日志"
    } else {
        tab.title()
    };
    ui.horizontal(|ui| {
        ui.set_height(48.0);
        if (show_logs
            || show_rulesets
            || show_import
            || show_nodes
            || show_group
            || show_subs
            || show_sub_detail
            || show_sub_add)
            && back_button(ui, p, enabled).clicked()
        {
            *action = Some(UiAction::Back);
        }
        let title_font = egui::FontId::proportional(27.0);
        let title_width = text_width(ui, title, title_font.clone()).max(1.0);
        let (title_rect, _) =
            ui.allocate_exact_size(egui::vec2(title_width, 48.0), egui::Sense::hover());
        text_semibold(
            ui.painter(),
            egui::pos2(title_rect.left(), title_rect.center().y),
            title,
            title_font,
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !show_import && !show_group && !show_sub_detail && !show_sub_add {
                if show_subs {
                    if add_button(ui, p, enabled, "添加订阅").clicked() {
                        *action = Some(UiAction::OpenSubAdd);
                    }
                } else if show_nodes {
                    if refresh_button(ui, p, enabled).clicked() {
                        *action = Some(UiAction::RefreshNodes);
                    }
                } else if show_rulesets {
                    if refresh_button(ui, p, enabled).clicked() {
                        *action = Some(UiAction::RefreshRulesets);
                    }
                } else if tab == Tab::Profiles {
                    profiles_menu(ui, p, enabled, has_profiles, action);
                } else if refresh_button(ui, p, enabled).clicked() {
                    *action = Some(if show_logs {
                        UiAction::RefreshLogs
                    } else if tab == Tab::Settings {
                        UiAction::RefreshSettings
                    } else {
                        UiAction::RefreshStatus
                    });
                }
            }
        });
    });
}

fn profiles_menu(
    ui: &mut egui::Ui,
    p: &Palette,
    enabled: bool,
    has_profiles: bool,
    action: &mut Option<UiAction>,
) {
    let response = app_bar_button(ui, p, enabled, "更多操作", draw_more);
    egui::containers::Popup::menu(&response)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(8.0)
        .frame(
            egui::Frame::popup(ui.style())
                .fill(p.card)
                .corner_radius(egui::CornerRadius::same(22))
                .inner_margin(egui::Margin::same(6)),
        )
        .show(|ui| {
            ui.set_width(208.0);
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 2.0);
            menu_item(
                ui,
                p,
                "导入配置",
                draw_import_glyph,
                UiAction::OpenImport,
                action,
            );
            menu_item(
                ui,
                p,
                "订阅",
                draw_link_glyph,
                UiAction::OpenSubs,
                action,
            );
            menu_item(
                ui,
                p,
                "节点延迟",
                draw_latency_glyph,
                UiAction::OpenNodes,
                action,
            );
            menu_item_enabled(
                ui,
                p,
                has_profiles,
                "导出配置",
                draw_export_glyph,
                UiAction::ExportConfig,
                action,
            );
            if has_profiles {
                let (hint, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 22.0),
                    egui::Sense::hover(),
                );
                ui.painter().text(
                    egui::pos2(hint.left() + 12.0, hint.center().y),
                    egui::Align2::LEFT_CENTER,
                    "导出文件含节点密码",
                    egui::FontId::proportional(11.0),
                    p.on_page_variant,
                );
            }
        });
}

fn menu_item(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    glyph: fn(&egui::Painter, egui::Rect, egui::Color32),
    on_click: UiAction,
    action: &mut Option<UiAction>,
) {
    menu_item_enabled(ui, p, true, label, glyph, on_click, action);
}

fn menu_item_enabled(
    ui: &mut egui::Ui,
    p: &Palette,
    enabled: bool,
    label: &str,
    glyph: fn(&egui::Painter, egui::Rect, egui::Color32),
    on_click: UiAction,
    action: &mut Option<UiAction>,
) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 48.0),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if enabled && response.hovered() {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(16), p.tone2);
    }
    let ink = if enabled {
        p.on_page
    } else {
        p.on_page.gamma_multiply(0.38)
    };
    glyph(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::pos2(rect.left() + 24.0, rect.center().y),
            egui::vec2(20.0, 20.0),
        ),
        ink,
    );
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + 46.0, rect.center().y),
        label,
        egui::FontId::proportional(15.0),
        ink,
        egui::Align2::LEFT_CENTER,
    );
    if enabled && response.clicked() {
        *action = Some(on_click);
        egui::containers::Popup::close_all(ui.ctx());
    }
}

fn back_button(ui: &mut egui::Ui, p: &Palette, enabled: bool) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), sense);
    ui.painter().circle_filled(rect.center(), 20.0, p.tone2);
    let color = if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    let center = rect.center();
    ui.painter().line_segment(
        [
            center + egui::vec2(4.0, -7.0),
            center + egui::vec2(-3.0, 0.0),
        ],
        egui::Stroke::new(2.0, color),
    );
    ui.painter().line_segment(
        [
            center + egui::vec2(-3.0, 0.0),
            center + egui::vec2(4.0, 7.0),
        ],
        egui::Stroke::new(2.0, color),
    );
    response.on_hover_text("返回")
}

fn app_bar_button(
    ui: &mut egui::Ui,
    p: &Palette,
    enabled: bool,
    hint: &str,
    glyph: fn(&egui::Painter, egui::Pos2, egui::Color32),
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let disc = if !enabled {
        p.tone2.gamma_multiply(0.6)
    } else if pressed {
        mix(p.tone2, p.on_page, 0.10)
    } else if hovered {
        mix(p.tone2, p.on_page, 0.06)
    } else {
        p.tone2
    };
    ui.painter().circle_filled(rect.center(), 20.0, disc);
    let color = if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    glyph(ui.painter(), rect.center(), color);
    response.on_hover_text(hint)
}

fn refresh_button(ui: &mut egui::Ui, p: &Palette, enabled: bool) -> egui::Response {
    app_bar_button(ui, p, enabled, "刷新", |painter, center, color| {
        draw_refresh(painter, center, 7.5, color)
    })
}

fn add_button(ui: &mut egui::Ui, p: &Palette, enabled: bool, hint: &str) -> egui::Response {
    app_bar_button(ui, p, enabled, hint, draw_plus)
}

fn draw_plus(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    let half = 8.0;
    let stroke = egui::Stroke::new(2.0, color);
    painter.line_segment(
        [
            center - egui::vec2(half, 0.0),
            center + egui::vec2(half, 0.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center - egui::vec2(0.0, half),
            center + egui::vec2(0.0, half),
        ],
        stroke,
    );
}

fn draw_more(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    for offset in [-6.0, 0.0, 6.0] {
        painter.circle_filled(center + egui::vec2(offset, 0.0), 1.9, color);
    }
}

fn draw_refresh(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: egui::Color32) {
    let start = 0.6_f32;
    let end = 5.2_f32;
    let steps = 28;
    let points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let angle = start + (end - start) * i as f32 / steps as f32;
            center + egui::vec2(radius * angle.cos(), radius * angle.sin())
        })
        .collect();
    painter.add(egui::Shape::line(
        points.clone(),
        egui::Stroke::new(2.0, color),
    ));
    let tip = *points.last().unwrap();
    let prev = points[points.len() - 2];
    let dir = (tip - prev).normalized();
    let normal = egui::vec2(-dir.y, dir.x);
    let back = tip - dir * 5.0;
    painter.line_segment([tip, back + normal * 4.0], egui::Stroke::new(2.0, color));
    painter.line_segment([tip, back - normal * 4.0], egui::Stroke::new(2.0, color));
}

fn progress_bar(ui: &mut egui::Ui, p: &Palette, busy: bool) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.0), egui::Sense::hover());
    if !busy {
        return;
    }
    let time = ui.input(|i| i.time) as f32;
    let width = rect.width();
    let segment = width * 0.30;
    let x = ((time * 0.45) % 1.0) * (width + segment) - segment;
    let segment_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + x, rect.top()),
        egui::vec2(segment, rect.height()),
    )
    .intersect(rect);
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(2), p.tone2);
    ui.painter()
        .rect_filled(segment_rect, egui::CornerRadius::same(2), p.primary);
}

fn error_banner(ui: &mut egui::Ui, p: &Palette, error: &str) {
    egui::Frame::NONE
        .fill(p.error_container)
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(error)
                    .size(13.0)
                    .color(p.on_error_container),
            );
        });
}

fn success_banner(ui: &mut egui::Ui, p: &Palette, notice: &str) {
    egui::Frame::NONE
        .fill(p.ok_container)
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(notice)
                    .size(13.0)
                    .color(p.on_ok_container),
            );
        });
}

fn status_chip(phase: &str) -> (&'static str, ChipTone, bool) {
    match phase {
        "connected" => ("运行中", ChipTone::Ok, true),
        "starting" => ("启动中", ChipTone::Warn, true),
        "stopping" => ("停止中", ChipTone::Warn, true),
        "stopped" => ("已停止", ChipTone::Idle, false),
        "error" => ("错误", ChipTone::Error, false),
        _ => ("未知", ChipTone::Idle, false),
    }
}

fn status_sub(phase: &str) -> String {
    match phase {
        "connected" => "已连接 · 10 秒刷新".to_owned(),
        "starting" => "正在启动核心…".to_owned(),
        "stopping" => "正在停止核心…".to_owned(),
        "stopped" => "未运行 · 点按右侧启动".to_owned(),
        "error" => "请查看日志，或点按重启".to_owned(),
        "" => "正在读取状态…".to_owned(),
        other => other.to_owned(),
    }
}

fn chip_colors(p: &Palette, tone: ChipTone) -> (egui::Color32, egui::Color32) {
    match tone {
        ChipTone::Idle => (p.tone2, p.on_page_variant),
        ChipTone::Ok => (p.ok_container, p.on_ok_container),
        ChipTone::Warn => (p.warn_container, p.on_warn_container),
        ChipTone::Error => (p.error_container, p.on_error_container),
    }
}

fn chip(
    ui: &egui::Ui,
    p: &Palette,
    pos: egui::Pos2,
    label: &str,
    tone: ChipTone,
    dot: bool,
) -> f32 {
    let font = egui::FontId::proportional(11.0);
    let text_w = text_width(ui, label, font.clone());
    let width = 10.0 + if dot { 11.0 } else { 0.0 } + text_w + 10.0;
    let rect = egui::Rect::from_min_size(pos, egui::vec2(width, 24.0));
    let (bg, fg) = chip_colors(p, tone);
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(RADIUS), bg);
    let mut x = rect.left() + 10.0;
    if dot {
        ui.painter()
            .circle_filled(egui::pos2(x + 2.5, rect.center().y), 2.5, fg);
        x += 11.0;
    }
    ui.painter().text(
        egui::pos2(x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    width
}

fn draw_status_glyph(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    painter.circle_stroke(center, 6.0, egui::Stroke::new(1.2, color));
    painter.circle_filled(center, 2.0, color);
}

fn draw_speed_glyph(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    let points = vec![
        center + egui::vec2(-7.0, 3.0),
        center + egui::vec2(-2.0, -1.0),
        center + egui::vec2(2.0, 1.0),
        center + egui::vec2(7.0, -4.0),
    ];
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.4, color)));
    painter.circle_filled(center + egui::vec2(7.0, -4.0), 1.8, color);
}

fn draw_arrow(
    painter: &egui::Painter,
    center: egui::Pos2,
    up: bool,
    color: egui::Color32,
    size: f32,
) {
    let tip = if up {
        center - egui::vec2(0.0, size)
    } else {
        center + egui::vec2(0.0, size)
    };
    let tail = if up {
        center + egui::vec2(0.0, size)
    } else {
        center - egui::vec2(0.0, size)
    };
    painter.line_segment([tail, tip], egui::Stroke::new(1.4, color));
    let dir = (tip - tail).normalized();
    let normal = egui::vec2(-dir.y, dir.x);
    let back = tip - dir * 4.0;
    painter.line_segment([tip, back + normal * 3.0], egui::Stroke::new(1.4, color));
    painter.line_segment([tip, back - normal * 3.0], egui::Stroke::new(1.4, color));
}

fn draw_play_pause(
    painter: &egui::Painter,
    center: egui::Pos2,
    size: f32,
    color: egui::Color32,
    t: f32,
) {
    if t > 0.001 {
        let c = color.gamma_multiply(t);
        let bar = size * 0.22;
        let offset = size * 0.24;
        painter.rect_filled(
            egui::Rect::from_center_size(center - egui::vec2(offset, 0.0), egui::vec2(bar, size)),
            egui::CornerRadius::same(2),
            c,
        );
        painter.rect_filled(
            egui::Rect::from_center_size(center + egui::vec2(offset, 0.0), egui::vec2(bar, size)),
            egui::CornerRadius::same(2),
            c,
        );
    }
    if t < 0.999 {
        let c = color.gamma_multiply(1.0 - t);
        let s = size * 0.5;
        let points = vec![
            center + egui::vec2(-s * 0.55, -s),
            center + egui::vec2(-s * 0.55, s),
            center + egui::vec2(s * 0.9, 0.0),
        ];
        painter.add(egui::Shape::convex_polygon(points, c, egui::Stroke::NONE));
    }
}

fn toggle_button(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    running: bool,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with("start-toggle"), sense);
    let t = ui.ctx().animate_bool_with_time(response.id, running, 0.22);

    if enabled {
        for i in 0..6 {
            let radius = 44.0 + i as f32 * 1.4;
            ui.painter().circle_filled(
                rect.center() + egui::vec2(0.0, 8.0 + i as f32 * 1.1),
                radius,
                with_alpha(p.primary, 3),
            );
        }
    }

    let scale = if enabled && response.is_pointer_button_down_on() {
        0.96
    } else {
        1.0
    };
    let radius = 44.0 * scale;
    let fill = if !enabled {
        p.tone2
    } else if response.hovered() {
        mix(p.primary, p.on_primary, 0.08)
    } else {
        p.primary
    };
    ui.painter().circle_filled(rect.center(), radius, fill);
    let ink = if enabled {
        p.on_primary
    } else {
        p.on_page_variant
    };
    draw_play_pause(ui.painter(), rect.center(), 27.0 * scale, ink, t);
    response.on_hover_text(if running { "停止" } else { "启动" })
}

fn status_card(
    ui: &mut egui::Ui,
    p: &Palette,
    state: Option<&State>,
    core_mem: Option<CoreMem>,
    error: Option<&str>,
    busy: bool,
    action: &mut Option<UiAction>,
) {
    let rect = card(ui, p, 204.0);
    let pad = 18.0;
    let phase = state.map(|s| s.phase.as_str()).unwrap_or("");
    let connected = phase == "connected";
    let in_between = matches!(phase, "starting" | "stopping");
    let running = connected || in_between;
    let enabled = !busy;

    let toggle_center = egui::pos2(rect.right() - pad - 44.0, rect.center().y);
    dodecagon(
        ui.painter(),
        toggle_center,
        62.0,
        with_alpha(p.primary, if p.dark { 26 } else { 18 }),
    );

    let left = rect.left() + pad;
    let top = rect.top() + pad;
    let title_font = egui::FontId::proportional(15.0);
    draw_status_glyph(
        ui.painter(),
        egui::pos2(left + 7.0, top + 12.0),
        p.on_page_variant,
    );
    text_semibold(
        ui.painter(),
        egui::pos2(left + 18.0, top + 12.0),
        "状态",
        title_font.clone(),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let (chip_label, tone, dot) = if state.is_none() && error.is_some() {
        ("错误", ChipTone::Error, false)
    } else {
        status_chip(phase)
    };
    let chip_x = left + 18.0 + text_width(ui, "状态", title_font) + 10.0;
    chip(ui, p, egui::pos2(chip_x, top), chip_label, tone, dot);

    let profile = state
        .map(|s| s.profile_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("—");
    let profile = display_tag(profile);
    let max_width = (rect.width() - pad * 2.0 - 88.0 - 14.0).max(80.0);
    let (profile, profile_font) = fit_text(ui, &profile, 33.0, 21.0, max_width);
    let profile_color = if running {
        p.on_page
    } else {
        p.on_page_variant
    };
    ui.painter().text(
        egui::pos2(left, top + 30.0),
        egui::Align2::LEFT_TOP,
        profile,
        profile_font,
        profile_color,
    );
    let sub = if state.is_none() && error.is_some() {
        "无法读取状态".to_owned()
    } else {
        status_sub(phase)
    };
    ui.painter().text(
        egui::pos2(left, top + 76.0),
        egui::Align2::LEFT_TOP,
        sub,
        egui::FontId::proportional(13.0),
        p.on_page_variant,
    );

    let cell_x = left;
    let cell_bottom = rect.bottom() - pad;
    let data_x = cell_x + 92.0;
    let label_font = egui::FontId::proportional(10.0);
    ui.painter().text(
        egui::pos2(cell_x, cell_bottom - 34.0),
        egui::Align2::LEFT_CENTER,
        "进程内存",
        label_font.clone(),
        p.on_page_variant,
    );
    ui.painter().text(
        egui::pos2(data_x, cell_bottom - 34.0),
        egui::Align2::LEFT_CENTER,
        "数据内存",
        label_font,
        p.on_page_variant,
    );
    let metric = |bytes: Option<u64>| match bytes {
        Some(bytes) => (fmt_bytes(bytes), p.on_page),
        None => ("—".to_owned(), p.on_page_variant),
    };
    let (process_text, process_color) = metric(core_mem.map(|mem| mem.process));
    let (data_text, data_color) = metric(core_mem.and_then(|mem| mem.data));
    ui.painter().text(
        egui::pos2(cell_x, cell_bottom - 13.0),
        egui::Align2::LEFT_CENTER,
        &process_text,
        font_for(&process_text, 18.0),
        process_color,
    );
    ui.painter().text(
        egui::pos2(data_x, cell_bottom - 13.0),
        egui::Align2::LEFT_CENTER,
        &data_text,
        font_for(&data_text, 18.0),
        data_color,
    );

    let toggle_rect = egui::Rect::from_center_size(toggle_center, egui::vec2(88.0, 88.0));
    let toggle_enabled = enabled && !in_between;
    let response = toggle_button(ui, p, toggle_rect, running, toggle_enabled);
    if response.clicked() {
        *action = Some(if connected {
            UiAction::Stop
        } else {
            UiAction::Start
        });
    }
}

fn speed_parts(bytes_per_sec: f64) -> (String, &'static str) {
    const UNITS: [&str; 5] = ["B/s", "KB/s", "MB/s", "GB/s", "TB/s"];
    let mut value = bytes_per_sec.max(0.0);
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let number = if value >= 100.0 || unit == 0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    };
    (number, UNITS[unit])
}

fn draw_chart(
    painter: &egui::Painter,
    rect: egui::Rect,
    history: &VecDeque<f64>,
    color: egui::Color32,
) {
    painter.line_segment(
        [
            egui::pos2(rect.left(), rect.bottom() - 0.5),
            egui::pos2(rect.right(), rect.bottom() - 0.5),
        ],
        egui::Stroke::new(1.2, color.gamma_multiply(0.55)),
    );
    if history.len() < 2 || !history.iter().any(|v| *v > 0.0) {
        return;
    }
    let max = history
        .iter()
        .cloned()
        .fold(0.0, f64::max)
        .max(8.0 * 1024.0);
    let n = history.len();
    let points: Vec<egui::Pos2> = history
        .iter()
        .enumerate()
        .map(|(i, value)| {
            let x = rect.left() + rect.width() * i as f32 / (n - 1) as f32;
            let y = rect.bottom() - (value / max).min(1.0) as f32 * rect.height();
            egui::pos2(x, y)
        })
        .collect();
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.6, color)));
}

fn speed_tile(
    ui: &egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    history: &VecDeque<f64>,
    speed: Option<f64>,
    total: Option<u64>,
    up: bool,
) {
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(RADIUS), p.tone);
    let series = if up {
        mix(p.primary, p.card, 0.45)
    } else {
        p.primary
    };
    let x = rect.left() + 14.0;
    let y = rect.top() + 12.0;
    draw_arrow(
        ui.painter(),
        egui::pos2(x + 5.0, y + 6.0),
        up,
        if up { p.on_page_variant } else { p.primary },
        5.0,
    );
    ui.painter().text(
        egui::pos2(x + 14.0, y + 6.0),
        egui::Align2::LEFT_CENTER,
        if up { "上传" } else { "下载" },
        egui::FontId::proportional(11.0),
        p.on_page_variant,
    );

    let chart = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 10.0, rect.top() + 76.0),
        egui::pos2(rect.right() - 10.0, rect.bottom() - 8.0),
    );
    draw_chart(ui.painter(), chart, history, series);

    if let Some(speed) = speed {
        let (value, unit) = speed_parts(speed);
        let figure_font = bold_font(26.0);
        ui.painter().text(
            egui::pos2(x, y + 20.0),
            egui::Align2::LEFT_TOP,
            &value,
            figure_font.clone(),
            p.on_page,
        );
        let value_width = text_width(ui, &value, figure_font);
        ui.painter().text(
            egui::pos2(x + value_width + 3.0, y + 34.0),
            egui::Align2::LEFT_TOP,
            unit,
            egui::FontId::proportional(10.5),
            p.on_page_variant,
        );
    } else {
        ui.painter().text(
            egui::pos2(x, y + 20.0),
            egui::Align2::LEFT_TOP,
            "—",
            egui::FontId::proportional(24.0),
            p.on_page_variant,
        );
    }
    let total = match total {
        Some(total) => format!("总计 {}", fmt_bytes(total)),
        None => "总计 —".to_owned(),
    };
    ui.painter().text(
        egui::pos2(x, y + 54.0),
        egui::Align2::LEFT_TOP,
        total,
        egui::FontId::proportional(10.5),
        p.on_page_variant,
    );
}

fn traffic_card(ui: &mut egui::Ui, p: &Palette, stats: Option<&Stats>, speeds: &Speeds) {
    let rect = card(ui, p, 190.0);
    let pad = 18.0;
    let left = rect.left() + pad;
    let top = rect.top() + pad;
    draw_speed_glyph(
        ui.painter(),
        egui::pos2(left + 8.0, top + 12.0),
        p.on_page_variant,
    );
    text_semibold(
        ui.painter(),
        egui::pos2(left + 20.0, top + 12.0),
        "网络流量",
        egui::FontId::proportional(15.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );

    let tiles_top = top + 24.0 + 12.0;
    let tile_height = rect.bottom() - pad - tiles_top;
    let gap = 10.0;
    let tile_width = (rect.width() - pad * 2.0 - gap) / 2.0;
    let tx = stats.map(|s| s.tx);
    let rx = stats.map(|s| s.rx);
    speed_tile(
        ui,
        p,
        egui::Rect::from_min_size(
            egui::pos2(left, tiles_top),
            egui::vec2(tile_width, tile_height),
        ),
        &speeds.up,
        speeds.up.back().copied(),
        tx,
        true,
    );
    speed_tile(
        ui,
        p,
        egui::Rect::from_min_size(
            egui::pos2(left + tile_width + gap, tiles_top),
            egui::vec2(tile_width, tile_height),
        ),
        &speeds.down,
        speeds.down.back().copied(),
        rx,
        false,
    );
}

fn draw_chevron(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    painter.line_segment(
        [
            egui::pos2(center.x - 2.5, center.y - 5.0),
            egui::pos2(center.x + 2.5, center.y),
        ],
        egui::Stroke::new(1.6, color),
    );
    painter.line_segment(
        [
            egui::pos2(center.x + 2.5, center.y),
            egui::pos2(center.x - 2.5, center.y + 5.0),
        ],
        egui::Stroke::new(1.6, color),
    );
}

fn ip_row(
    ui: &mut egui::Ui,
    p: &Palette,
    ip: Option<&IpInfo>,
    loading: bool,
    failed: bool,
    phase: &str,
) {
    let rect = card(ui, p, 92.0);
    let pad = 18.0;
    let top = rect.top() + 26.0;
    draw_globe_glyph(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::pos2(rect.left() + pad + 7.0, top),
            egui::vec2(14.0, 14.0),
        ),
        p.on_page_variant,
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad + 20.0, top),
        egui::Align2::LEFT_CENTER,
        "出口 IP",
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );

    let state = match phase {
        "connected" => "代理出口",
        "starting" | "stopping" => "切换中",
        "stopped" | "error" => "直连出口",
        _ => "当前出口",
    };
    let meta = if loading {
        "正在识别…".to_owned()
    } else if failed {
        "识别失败".to_owned()
    } else {
        match ip {
            Some(info) if !info.country.is_empty() && info.country != "XX" => {
                format!("{} · {state}", info.country)
            }
            _ => state.to_owned(),
        }
    };
    ui.painter().text(
        egui::pos2(rect.right() - pad, top),
        egui::Align2::RIGHT_CENTER,
        meta,
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );

    let (figure, color) = match ip {
        Some(info) if !info.ip.is_empty() => (info.ip.as_str(), p.on_page),
        _ => ("—", p.on_page_variant),
    };
    let (figure, font) = fit_text(ui, figure, 20.0, 12.0, rect.width() - pad * 2.0);
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 60.0),
        egui::Align2::LEFT_CENTER,
        figure,
        font,
        color,
    );
}

fn draw_globe_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let center = rect.center();
    let radius = rect.width().min(rect.height()) * 0.5 - 1.0;
    let stroke = egui::Stroke::new(1.3, color);
    painter.circle_stroke(center, radius, stroke);
    let steps = 28;
    let meridian: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let angle = i as f32 / steps as f32 * std::f32::consts::TAU;
            egui::pos2(
                center.x + radius * 0.45 * angle.cos(),
                center.y + radius * angle.sin(),
            )
        })
        .collect();
    painter.add(egui::Shape::line(meridian, stroke));
    painter.line_segment(
        [
            egui::pos2(center.x - radius, center.y),
            egui::pos2(center.x + radius, center.y),
        ],
        stroke,
    );
}

fn restart_card(ui: &mut egui::Ui, p: &Palette, enabled: bool, action: &mut Option<UiAction>) {
    let rect = card(ui, p, 92.0);
    let response = ui.interact(
        rect,
        ui.scope_id().with("restart-row"),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if enabled && response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(RADIUS),
            with_alpha(p.on_page, if p.dark { 5 } else { 4 }),
        );
    }
    let pad = 16.0;
    let badge_center = egui::pos2(rect.left() + pad + 24.0, rect.center().y);
    ui.painter().circle_filled(badge_center, 24.0, p.tone2);
    draw_refresh(
        ui.painter(),
        badge_center,
        9.0,
        if enabled {
            p.primary
        } else {
            p.primary.gamma_multiply(0.38)
        },
    );
    let text_x = rect.left() + pad + 48.0 + 12.0;
    let ink = if enabled {
        p.on_page
    } else {
        p.on_page.gamma_multiply(0.38)
    };
    let soft = if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        "重启服务",
        egui::FontId::proportional(16.0),
        ink,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 12.0),
        egui::Align2::LEFT_CENTER,
        "重新启动 sing-box 核心",
        egui::FontId::proportional(12.0),
        soft,
    );
    draw_chevron(
        ui.painter(),
        egui::pos2(rect.right() - pad - 10.0, rect.center().y),
        soft,
    );
    if response.clicked() {
        *action = Some(UiAction::Restart);
    }
}

fn draw_power(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: egui::Color32) {
    let start = -1.2_f32;
    let sweep = 5.5_f32;
    let steps = 24;
    let points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let angle = start + sweep * i as f32 / steps as f32;
            center + egui::vec2(radius * angle.cos(), radius * angle.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.8, color)));
    painter.line_segment(
        [
            center + egui::vec2(0.0, -radius),
            center + egui::vec2(0.0, -radius * 0.15),
        ],
        egui::Stroke::new(1.8, color),
    );
}

fn draw_power_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    draw_power(painter, rect.center(), rect.width() / 2.0, color);
}

fn switch_at(
    ui: &mut egui::Ui,
    p: &Palette,
    id: &str,
    rect: egui::Rect,
    on: bool,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with((id, "switch")), sense);
    let track = egui::Rect::from_center_size(rect.center(), egui::vec2(52.0, 32.0));
    let t = ui.ctx().animate_bool_with_time(response.id, on, 0.15);
    let track_color = if !enabled {
        mix(p.card, p.on_page, 0.12)
    } else if on {
        if response.hovered() {
            mix(p.primary, p.on_page, 0.06)
        } else {
            p.primary
        }
    } else if response.hovered() {
        mix(p.tone2, p.on_page, 0.06)
    } else {
        p.tone2
    };
    ui.painter()
        .rect_filled(track, egui::CornerRadius::same(RADIUS), track_color);
    if !on {
        ui.painter().rect_stroke(
            track,
            egui::CornerRadius::same(RADIUS),
            egui::Stroke::new(2.0, if enabled { p.outline } else { p.tone2 }),
            egui::epaint::StrokeKind::Inside,
        );
    }
    let x = egui::lerp((track.left() + 16.0)..=(track.right() - 16.0), t);
    let thumb_color = if !enabled {
        p.on_page_variant.gamma_multiply(0.38)
    } else if on {
        p.on_primary
    } else {
        p.on_page_variant
    };
    ui.painter()
        .circle_filled(egui::pos2(x, track.center().y), 10.0, thumb_color);
    response
}

fn autostart_card(
    ui: &mut egui::Ui,
    p: &Palette,
    on: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let subtitle = if on {
        "随系统启动"
    } else {
        "仅手动启动"
    };
    if switch_card(
        ui,
        p,
        "autostart-row",
        "开机自启",
        subtitle,
        on,
        enabled,
        draw_power_glyph,
    ) {
        *action = Some(UiAction::Autostart(!on));
    }
}

fn switch_card(
    ui: &mut egui::Ui,
    p: &Palette,
    id: &str,
    title: &str,
    subtitle: &str,
    on: bool,
    enabled: bool,
    glyph: fn(&egui::Painter, egui::Rect, egui::Color32),
) -> bool {
    let rect = card(ui, p, 92.0);
    let pad = 16.0;
    let badge_center = egui::pos2(rect.left() + pad + 24.0, rect.center().y);
    let badge_fill = if on {
        if enabled {
            p.primary
        } else {
            p.primary.gamma_multiply(0.38)
        }
    } else {
        p.card
    };
    if on {
        dodecagon(ui.painter(), badge_center, 24.0, badge_fill);
    } else {
        ui.painter().circle_filled(badge_center, 24.0, badge_fill);
        ui.painter().circle_stroke(
            badge_center,
            23.5,
            egui::Stroke::new(
                1.0,
                if enabled {
                    p.outline
                } else {
                    p.outline.gamma_multiply(0.5)
                },
            ),
        );
    }
    let badge_ink = if !enabled {
        p.on_page_variant.gamma_multiply(0.38)
    } else if on {
        p.on_primary
    } else {
        p.on_page_variant
    };
    glyph(
        ui.painter(),
        egui::Rect::from_center_size(badge_center, egui::vec2(20.0, 20.0)),
        badge_ink,
    );

    let text_x = rect.left() + pad + 48.0 + 12.0;
    let ink = if enabled {
        p.on_page
    } else {
        p.on_page.gamma_multiply(0.38)
    };
    let soft = if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        title,
        egui::FontId::proportional(16.0),
        ink,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 12.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        egui::FontId::proportional(12.0),
        soft,
    );

    let switch_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - pad - 26.0, rect.center().y),
        egui::vec2(52.0, 48.0),
    );
    let switch = switch_at(ui, p, id, switch_rect, on, enabled);
    let row = ui.interact(
        rect,
        ui.scope_id().with((id, "row")),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    switch.clicked() || row.clicked()
}

fn link_row(
    ui: &mut egui::Ui,
    p: &Palette,
    enabled: bool,
    id: &str,
    title: &str,
    subtitle: &str,
    glyph_color: egui::Color32,
    glyph: fn(&egui::Painter, egui::Rect, egui::Color32),
    on_click: UiAction,
    action: &mut Option<UiAction>,
) {
    let rect = card(ui, p, 92.0);
    let response = ui.interact(
        rect,
        ui.scope_id().with(id),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if enabled && response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(RADIUS),
            with_alpha(p.on_page, if p.dark { 5 } else { 4 }),
        );
    }
    let pad = 16.0;
    let badge_center = egui::pos2(rect.left() + pad + 24.0, rect.center().y);
    ui.painter().circle_filled(badge_center, 24.0, p.tone2);
    let glyph_color = if enabled {
        glyph_color
    } else {
        glyph_color.gamma_multiply(0.38)
    };
    glyph(
        ui.painter(),
        egui::Rect::from_center_size(badge_center, egui::vec2(20.0, 20.0)),
        glyph_color,
    );
    let text_x = rect.left() + pad + 48.0 + 12.0;
    let title = middle_clip(ui, title, (rect.width() - 116.0).max(1.0), 16.0);
    let ink = if enabled {
        p.on_page
    } else {
        p.on_page.gamma_multiply(0.38)
    };
    let soft = if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &title,
        egui::FontId::proportional(16.0),
        ink,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 12.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        egui::FontId::proportional(12.0),
        soft,
    );
    draw_chevron(
        ui.painter(),
        egui::pos2(rect.right() - pad - 10.0, rect.center().y),
        soft,
    );
    if response.clicked() {
        *action = Some(on_click);
    }
}

fn logs_row(ui: &mut egui::Ui, p: &Palette, enabled: bool, action: &mut Option<UiAction>) {
    link_row(
        ui,
        p,
        enabled,
        "logs-row",
        "日志",
        "最近 300 行核心输出",
        p.on_page_variant,
        draw_log_glyph,
        UiAction::OpenLogs,
        action,
    );
}

fn share_card(
    ui: &mut egui::Ui,
    p: &Palette,
    share: Option<&ShareInfo>,
    loading: bool,
    toggling: bool,
    core_running: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let on = share.is_some_and(|share| share.enabled);
    let subtitle = if toggling {
        "正在切换…"
    } else if loading {
        "正在读取…"
    } else if share.is_none() {
        "状态读取失败"
    } else if on && !core_running {
        "已开启，核心未运行"
    } else if on {
        "已开启，热点设备自动分流"
    } else {
        "热点设备连接后自动分流"
    };
    let ready = enabled && !toggling && share.is_some();
    if switch_card(
        ui,
        p,
        "share-row",
        "热点共享",
        subtitle,
        on,
        ready,
        draw_share_glyph,
    ) {
        *action = Some(UiAction::SetShare(!on));
    }
}

fn rulesets_row(ui: &mut egui::Ui, p: &Palette, enabled: bool, action: &mut Option<UiAction>) {
    link_row(
        ui,
        p,
        enabled,
        "rulesets-row",
        "规则集",
        "查看并更新配置引用的规则集",
        p.on_page_variant,
        draw_ruleset_glyph,
        UiAction::OpenRulesets,
        action,
    );
}

fn rulesets_page(
    ui: &mut egui::Ui,
    p: &Palette,
    rulesets: &[RulesetInfo],
    loading: bool,
    updating: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    if rulesets.is_empty() {
        let rect = card(ui, p, 116.0);
        let pad = 18.0;
        text_semibold(
            ui.painter(),
            egui::pos2(rect.left() + pad, rect.top() + 38.0),
            if loading {
                "正在读取规则集…"
            } else {
                "当前配置没有引用规则集"
            },
            egui::FontId::proportional(15.0),
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.painter().text(
            egui::pos2(rect.left() + pad, rect.top() + 66.0),
            egui::Align2::LEFT_CENTER,
            if loading {
                "稍候即可看到规则集列表"
            } else {
                "在 route.rule_set 里添加 geosite:cn 之类的条目"
            },
            egui::FontId::proportional(12.0),
            p.on_page_variant,
        );
        ui.add_space(14.0);
        return;
    }
    if full_button(
        ui,
        p,
        if updating {
            "正在更新…"
        } else {
            "更新全部规则集"
        },
        true,
        enabled && !updating,
        "rulesets-update",
    )
    .clicked()
    {
        *action = Some(UiAction::UpdateRulesets);
    }
    ui.add_space(14.0);
    for ruleset in rulesets {
        ruleset_card(ui, p, ruleset);
        ui.add_space(14.0);
    }
}

fn ruleset_card(ui: &mut egui::Ui, p: &Palette, ruleset: &RulesetInfo) {
    let rect = card(ui, p, 84.0);
    let pad = 16.0;
    let badge_center = egui::pos2(rect.left() + pad + 24.0, rect.center().y);
    ui.painter().circle_filled(badge_center, 24.0, p.tone2);
    draw_ruleset_glyph(
        ui.painter(),
        egui::Rect::from_center_size(badge_center, egui::vec2(20.0, 20.0)),
        p.on_page_variant,
    );
    let text_x = rect.left() + pad + 48.0 + 12.0;
    let right_width = 64.0;
    let max_width = (rect.right() - pad - right_width - text_x).max(80.0);
    let title = if ruleset.tag.is_empty() {
        ruleset.source.as_str()
    } else {
        ruleset.tag.as_str()
    };
    let (title, font) = fit_text(ui, &display_tag(title), 15.0, 12.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &title,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let mut parts = Vec::new();
    if !ruleset.source.is_empty() {
        parts.push(ruleset.source.clone());
    }
    if !matches!(ruleset.kind.as_str(), "geosite" | "geoip" | "asn") {
        parts.push(kind_label(&ruleset.kind).to_owned());
    }
    if ruleset.cached && ruleset.bytes > 0 {
        parts.push(fmt_bytes(ruleset.bytes));
    }
    let subtitle = if parts.is_empty() {
        "—".to_owned()
    } else {
        parts.join(" · ")
    };
    let (subtitle, sub_font) = fit_text(ui, &subtitle, 11.5, 10.0, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        sub_font,
        p.on_page_variant,
    );
    let (label, color) = if ruleset.cached {
        ("已缓存".to_owned(), p.primary)
    } else if ruleset.kind == "remote" {
        ("远程".to_owned(), p.on_page_variant)
    } else {
        ("未缓存".to_owned(), p.error)
    };
    ui.painter().text(
        egui::pos2(rect.right() - pad, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        label,
        egui::FontId::proportional(11.5),
        color,
    );
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "geosite" | "geoip" | "asn" => kind,
        "local" => "本地文件",
        "remote" => "远程",
        _ => kind,
    }
}

fn import_card(
    ui: &mut egui::Ui,
    p: &Palette,
    size: usize,
    error: Option<&str>,
    enabled: bool,
    importing: bool,
    action: &mut Option<UiAction>,
) {
    let height = if error.is_some() { 392.0 } else { 340.0 };
    let rect = card(ui, p, height);
    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 18.0, rect.top() + 16.0),
        egui::pos2(rect.right() - 18.0, rect.bottom() - 16.0),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_width(inner.width());
            let (header, _) =
                ui.allocate_exact_size(egui::vec2(inner.width(), 24.0), egui::Sense::hover());
            draw_import_glyph(
                ui.painter(),
                egui::Rect::from_center_size(
                    egui::pos2(header.left() + 9.0, header.center().y),
                    egui::vec2(18.0, 18.0),
                ),
                p.primary,
            );
            text_semibold(
                ui.painter(),
                egui::pos2(header.left() + 22.0, header.center().y),
                "从剪贴板导入",
                egui::FontId::proportional(15.0),
                p.on_page,
                egui::Align2::LEFT_CENTER,
            );
            ui.add_space(14.0);
            let (block, _) = ui.allocate_exact_size(
                egui::vec2(inner.width(), 108.0),
                egui::Sense::hover(),
            );
            ui.painter()
                .rect_filled(block, egui::CornerRadius::same(RADIUS), p.tone2);
            ui.painter().text(
                egui::pos2(block.left() + 16.0, block.top() + 18.0),
                egui::Align2::LEFT_CENTER,
                "剪贴板配置",
                egui::FontId::proportional(10.0),
                p.on_page_variant,
            );
            let (figure, figure_color) = if size > 0 {
                (fmt_bytes(size as u64), p.on_page)
            } else {
                ("—".to_owned(), p.on_page_variant)
            };
            ui.painter().text(
                egui::pos2(block.left() + 16.0, block.top() + 44.0),
                egui::Align2::LEFT_CENTER,
                &figure,
                font_for(&figure, 28.0),
                figure_color,
            );
            let (status, status_color) = if importing {
                ("正在导入…", p.on_page_variant)
            } else if size > 0 {
                ("已读取，可以导入", p.primary)
            } else {
                ("没有可用文本", p.on_page_variant)
            };
            ui.painter().text(
                egui::pos2(block.left() + 16.0, block.bottom() - 20.0),
                egui::Align2::LEFT_CENTER,
                status,
                egui::FontId::proportional(12.0),
                status_color,
            );
            ui.add_space(14.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(
                        "导入会新增一份配置并切换过去，原有配置会保留；核心运行中会自动重启。配置只在本机读取，不会上传。",
                    )
                    .size(13.0)
                    .color(p.on_page_variant),
                )
                .wrap(),
            );
            if let Some(error) = error {
                ui.add_space(12.0);
                egui::Frame::NONE
                    .fill(p.error_container)
                    .corner_radius(egui::CornerRadius::same(RADIUS))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(error)
                                    .size(12.0)
                                    .color(p.on_error_container),
                            )
                            .wrap(),
                        );
                    });
            }

            let buttons_y = inner.bottom() - 48.0;
            let gap = 10.0;
            let read_width = ((inner.width() - gap) * 0.36).round();
            let import_width = inner.width() - gap - read_width;
            let read_rect = egui::Rect::from_min_size(
                egui::pos2(inner.left(), buttons_y),
                egui::vec2(read_width, 48.0),
            );
            let import_rect = egui::Rect::from_min_size(
                egui::pos2(inner.left() + read_width + gap, buttons_y),
                egui::vec2(import_width, 48.0),
            );
            if action_button(ui, p, read_rect, "重新读取", false, enabled, "import-read").clicked()
            {
                *action = Some(UiAction::ReadClipboard);
            }
            let label = if importing { "正在导入…" } else { "导入配置" };
            if action_button(
                ui,
                p,
                import_rect,
                label,
                true,
                enabled && size > 0,
                "import-run",
            )
            .clicked()
            {
                *action = Some(UiAction::ImportConfig);
            }
        },
    );
}

fn exports_card(
    ui: &mut egui::Ui,
    p: &Palette,
    files: &[ExportFile],
    error: Option<&str>,
    loading: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    ui.add_space(18.0);
    let (header, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover());
    text_semibold(
        ui.painter(),
        egui::pos2(header.left(), header.center().y),
        "从文件导入",
        egui::FontId::proportional(15.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.add_space(8.0);
    if let Some(error) = error {
        error_banner(ui, p, error);
        ui.add_space(14.0);
    }
    if files.is_empty() {
        if error.is_some() {
            return;
        }
        let rect = card(ui, p, 92.0);
        let pad = 18.0;
        text_semibold(
            ui.painter(),
            egui::pos2(rect.left() + pad, rect.center().y - 10.0),
            if loading {
                "正在读取文件…"
            } else {
                "没有可导入的文件"
            },
            egui::FontId::proportional(15.0),
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.painter().text(
            egui::pos2(rect.left() + pad, rect.center().y + 12.0),
            egui::Align2::LEFT_CENTER,
            if loading {
                "稍候即可看到 Download/sb4a"
            } else {
                "把配置 .json 放到手机 Download/sb4a"
            },
            egui::FontId::proportional(12.0),
            p.on_page_variant,
        );
        return;
    }
    for file in files {
        let subtitle = format!("{} · 点击导入", fmt_bytes(file.bytes));
        link_row(
            ui,
            p,
            enabled,
            &format!("export-file-{}", file.name),
            &file.name,
            &subtitle,
            p.on_page_variant,
            draw_import_glyph,
            UiAction::ImportFile(file.name.clone()),
            action,
        );
        ui.add_space(10.0);
    }
}

fn action_button(
    ui: &egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    label: &str,
    primary: bool,
    enabled: bool,
    id: &str,
) -> egui::Response {
    let response = ui.interact(
        rect,
        ui.scope_id().with(id),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let hovered = enabled && response.hovered();
    let fill = if !enabled {
        p.tone2.gamma_multiply(0.6)
    } else if primary {
        if hovered {
            mix(p.primary, p.on_primary, 0.08)
        } else {
            p.primary
        }
    } else if hovered {
        mix(p.tone2, p.on_page, 0.06)
    } else {
        p.tone2
    };
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(RADIUS), fill);
    let ink = if !enabled {
        p.on_page_variant.gamma_multiply(0.38)
    } else if primary {
        p.on_primary
    } else {
        p.on_page
    };
    text_semibold(
        ui.painter(),
        rect.center(),
        label,
        egui::FontId::proportional(15.0),
        ink,
        egui::Align2::CENTER_CENTER,
    );
    response
}

fn profiles_page(
    ui: &mut egui::Ui,
    p: &Palette,
    profiles: &[Profile],
    error: Option<&str>,
    loading: bool,
    notice: Option<&str>,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(10.0);
            if let Some(err) = error {
                error_banner(ui, p, err);
                ui.add_space(14.0);
            } else if let Some(notice) = notice {
                success_banner(ui, p, notice);
                ui.add_space(14.0);
            }
            if profiles.is_empty() {
                profiles_empty(ui, p, loading);
                ui.add_space(14.0);
            } else {
                for profile in profiles {
                    profile_row(ui, p, enabled, profile, action);
                    ui.add_space(14.0);
                }
            }
            ui.add_space(24.0);
        });
}

fn subscriptions_page(
    ui: &mut egui::Ui,
    p: &Palette,
    subscriptions: &[Subscription],
    loading: bool,
    updating: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    if subscriptions.is_empty() {
        let rect = card(ui, p, 116.0);
        let pad = 18.0;
        text_semibold(
            ui.painter(),
            egui::pos2(rect.left() + pad, rect.top() + 38.0),
            if loading {
                "正在读取订阅…"
            } else {
                "还没有订阅"
            },
            egui::FontId::proportional(15.0),
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.painter().text(
            egui::pos2(rect.left() + pad, rect.top() + 66.0),
            egui::Align2::LEFT_CENTER,
            if loading {
                "稍候即可看到订阅列表"
            } else {
                "点右上角 + 添加订阅地址"
            },
            egui::FontId::proportional(12.0),
            p.on_page_variant,
        );
        ui.add_space(14.0);
        return;
    }
    if subscriptions.len() > 1 {
        if full_button(
            ui,
            p,
            if updating {
                "正在更新…"
            } else {
                "更新全部订阅"
            },
            false,
            enabled && !updating,
            "subs-update-all",
        )
        .clicked()
        {
            *action = Some(UiAction::UpdateAllSubs);
        }
        ui.add_space(14.0);
    }
    for sub in subscriptions {
        subscription_row(ui, p, sub, enabled, action);
        ui.add_space(14.0);
    }
}

fn subscription_row(
    ui: &mut egui::Ui,
    p: &Palette,
    sub: &Subscription,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let rect = card(ui, p, 92.0);
    let response = ui.interact(
        rect,
        ui.scope_id().with(("sub-row", sub.name.as_str())),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if enabled && response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(RADIUS),
            with_alpha(p.on_page, if p.dark { 5 } else { 4 }),
        );
    }
    let pad = 16.0;
    let badge_center = egui::pos2(rect.left() + pad + 24.0, rect.center().y);
    ui.painter().circle_filled(badge_center, 24.0, p.tone2);
    draw_link_glyph(
        ui.painter(),
        egui::Rect::from_center_size(badge_center, egui::vec2(20.0, 20.0)),
        p.on_page_variant,
    );
    let text_x = rect.left() + pad + 48.0 + 12.0;
    let right_space = if sub.active { 52.0 + 10.0 } else { 0.0 };
    let max_width = (rect.right() - pad - 24.0 - right_space - text_x).max(80.0);
    let (name, font) = fit_text(ui, &display_tag(&sub.name), 16.0, 13.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &name,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let (subtitle, color) = if !sub.error.is_empty() {
        ("上次更新失败，点按查看".to_owned(), p.error)
    } else if sub.revision.is_empty() {
        ("尚未更新，点按查看".to_owned(), p.on_page_variant)
    } else {
        (
            format!("{} 个节点 · {}", sub.nodes, updated_ago(sub.updated_at)),
            p.on_page_variant,
        )
    };
    let (subtitle, sub_font) = fit_text(ui, &subtitle, 12.0, 10.5, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 12.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        sub_font,
        color,
    );
    if sub.active {
        let pill = egui::Rect::from_min_size(
            egui::pos2(rect.right() - pad - 24.0 - 52.0, rect.center().y - 12.0),
            egui::vec2(52.0, 24.0),
        );
        ui.painter()
            .rect_filled(pill, egui::CornerRadius::same(RADIUS), p.ok_container);
        ui.painter().text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            "当前",
            egui::FontId::proportional(11.0),
            p.on_ok_container,
        );
    }
    draw_chevron(
        ui.painter(),
        egui::pos2(rect.right() - pad - 10.0, rect.center().y),
        p.on_page_variant,
    );
    if enabled && response.clicked() {
        *action = Some(UiAction::OpenSubDetail(sub.name.clone()));
    }
}

fn subscription_detail_page(
    ui: &mut egui::Ui,
    p: &Palette,
    sub: &Subscription,
    confirm_remove: bool,
    enabled: bool,
    updating: bool,
    action: &mut Option<UiAction>,
) {
    let rect = card(ui, p, 104.0);
    let pad = 18.0;
    let max_width = rect.width() - pad * 2.0 - 64.0;
    let (name, font) = fit_text(ui, &display_tag(&sub.name), 20.0, 14.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + pad, rect.top() + 38.0),
        &name,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let source = display_sub_url(&sub.url);
    let template = if sub.template.is_empty() {
        "default"
    } else {
        &sub.template
    };
    let (meta, meta_font) = fit_text(
        ui,
        &format!("{template} 模板 · {source}"),
        12.0,
        10.0,
        rect.width() - pad * 2.0,
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 68.0),
        egui::Align2::LEFT_CENTER,
        meta,
        meta_font,
        p.on_page_variant,
    );
    if sub.active {
        let pill = egui::Rect::from_min_size(
            egui::pos2(rect.right() - pad - 52.0, rect.top() + 26.0),
            egui::vec2(52.0, 24.0),
        );
        ui.painter()
            .rect_filled(pill, egui::CornerRadius::same(RADIUS), p.ok_container);
        ui.painter().text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            "当前",
            egui::FontId::proportional(11.0),
            p.on_ok_container,
        );
    }
    ui.add_space(14.0);

    let info = card(ui, p, 148.0);
    let left = info.left() + pad;
    let label_x = left;
    let value_x = left + 64.0;
    let mut y = info.top() + 28.0;
    let rows = [
        ("节点", format!("{}", sub.nodes)),
        ("更新", updated_ago(sub.updated_at)),
        ("流量", sub_traffic(sub.userinfo.as_ref())),
        ("到期", sub_expiry(sub.userinfo.as_ref())),
    ];
    for (label, value) in rows {
        ui.painter().text(
            egui::pos2(label_x, y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(12.0),
            p.on_page_variant,
        );
        let (value, font) = fit_text(
            ui,
            &value,
            13.0,
            11.0,
            (info.right() - pad - value_x).max(80.0),
        );
        ui.painter().text(
            egui::pos2(value_x, y),
            egui::Align2::LEFT_CENTER,
            value,
            font,
            p.on_page,
        );
        y += 28.0;
    }
    ui.add_space(14.0);

    if full_button(
        ui,
        p,
        if updating {
            "正在更新…"
        } else {
            "更新订阅"
        },
        true,
        enabled && !updating,
        "sub-update",
    )
    .clicked()
    {
        *action = Some(UiAction::UpdateSub(sub.name.clone()));
    }
    ui.add_space(10.0);
    if !sub.active && !sub.revision.is_empty() {
        if full_button(
            ui,
            p,
            "切换到此配置",
            false,
            enabled && !updating,
            "sub-switch",
        )
        .clicked()
        {
            *action = Some(UiAction::UseProfile(sub.revision.clone()));
        }
        ui.add_space(10.0);
    }
    let delete_label = if confirm_remove {
        "再次点按确认删除"
    } else {
        "删除订阅"
    };
    if full_button(
        ui,
        p,
        delete_label,
        false,
        enabled && !updating,
        "sub-remove",
    )
    .clicked()
    {
        *action = Some(if confirm_remove {
            UiAction::RemoveSub(sub.name.clone())
        } else {
            UiAction::ConfirmRemoveSub(sub.name.clone())
        });
    }
}

fn subscription_add_page(
    ui: &mut egui::Ui,
    p: &Palette,
    name: &mut String,
    url: &mut String,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let rect = card(ui, p, 300.0);
    let pad = 18.0;
    let field_width = rect.width() - pad * 2.0;
    fn sub_text_edit<'a>(
        text: &'a mut String,
        hint: &'a str,
        color: egui::Color32,
    ) -> egui::TextEdit<'a> {
        egui::TextEdit::singleline(text)
            .font(egui::FontId::proportional(14.0))
            .text_color(color)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 12)))
            .align(egui::Align2::LEFT_CENTER)
            .hint_text(hint)
            .desired_width(f32::INFINITY)
    }
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 28.0),
        egui::Align2::LEFT_CENTER,
        "订阅名称",
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
    let name_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.top() + 42.0),
        egui::vec2(field_width, 48.0),
    );
    ui.painter()
        .rect_filled(name_rect, egui::CornerRadius::same(RADIUS), p.tone2);
    ui.put(name_rect, sub_text_edit(name, "例如：我的机场", p.on_page));
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 116.0),
        egui::Align2::LEFT_CENTER,
        "订阅链接",
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
    let url_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.top() + 130.0),
        egui::vec2(field_width, 48.0),
    );
    ui.painter()
        .rect_filled(url_rect, egui::CornerRadius::same(RADIUS), p.tone2);
    ui.put(
        url_rect,
        sub_text_edit(url, "https://example.com/sub?token=…", p.on_page),
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 208.0),
        egui::Align2::LEFT_CENTER,
        "链接通常包含令牌，只保存在本机，不会上传。",
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
    let gap = 10.0;
    let buttons_y = rect.bottom() - pad - 48.0;
    let read_width = ((field_width - gap) * 0.36).round();
    let paste_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, buttons_y),
        egui::vec2(read_width, 48.0),
    );
    let save_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad + read_width + gap, buttons_y),
        egui::vec2(field_width - gap - read_width, 48.0),
    );
    if action_button(ui, p, paste_rect, "粘贴链接", false, enabled, "sub-paste").clicked() {
        *action = Some(UiAction::ReadSubClipboard);
    }
    if action_button(
        ui,
        p,
        save_rect,
        "保存并更新",
        true,
        enabled && !name.trim().is_empty() && !url.trim().is_empty(),
        "sub-save",
    )
    .clicked()
    {
        *action = Some(UiAction::AddSub);
    }
}

fn full_button(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    primary: bool,
    enabled: bool,
    id: &str,
) -> egui::Response {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
    action_button(ui, p, rect, label, primary, enabled, id)
}

fn nodes_page(
    ui: &mut egui::Ui,
    p: &Palette,
    nodes: &[Node],
    groups: &[Group],
    delays: &HashMap<String, Option<u64>>,
    error: Option<&str>,
    loading: bool,
    testing: bool,
    action: &mut Option<UiAction>,
) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(10.0);
            if let Some(err) = error {
                error_banner(ui, p, err);
                ui.add_space(14.0);
            }
            for group in groups {
                group_row(ui, p, group, action);
                ui.add_space(14.0);
            }
            if nodes.is_empty() {
                nodes_empty(ui, p, loading);
                ui.add_space(14.0);
            } else {
                for node in nodes {
                    node_row(ui, p, node, delays.get(&node.tag).copied(), testing);
                    ui.add_space(14.0);
                }
            }
            ui.add_space(10.0);
        });
}

fn group_row(ui: &mut egui::Ui, p: &Palette, group: &Group, action: &mut Option<UiAction>) {
    let rect = card(ui, p, 92.0);
    let response = ui.interact(
        rect,
        ui.scope_id().with(("group-row", group.tag.as_str())),
        egui::Sense::click(),
    );
    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(RADIUS),
            with_alpha(p.on_page, if p.dark { 5 } else { 4 }),
        );
    }
    let pad = 16.0;
    let badge_center = egui::pos2(rect.left() + pad + 24.0, rect.center().y);
    ui.painter().circle_filled(badge_center, 24.0, p.tone2);
    draw_group_glyph(
        ui.painter(),
        egui::Rect::from_center_size(badge_center, egui::vec2(20.0, 20.0)),
        p.on_page_variant,
    );
    let text_x = rect.left() + pad + 60.0;
    let max_width = (rect.width() - (text_x - rect.left()) - pad - 30.0).max(80.0);
    let (tag, font) = fit_text(ui, &display_tag(&group.tag), 16.0, 13.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &tag,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let subtitle = if group.selectable {
        format!("当前：{}", display_tag(&group.now))
    } else {
        format!("自动选择：{}", display_tag(&group.now))
    };
    let (subtitle, sub_font) = fit_text(ui, &subtitle, 12.0, 10.5, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 12.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        sub_font,
        p.on_page_variant,
    );
    draw_chevron(
        ui.painter(),
        egui::pos2(rect.right() - pad - 10.0, rect.center().y),
        p.on_page_variant,
    );
    if response.clicked() {
        *action = Some(UiAction::OpenGroup(group.tag.clone()));
    }
}

fn group_page(
    ui: &mut egui::Ui,
    p: &Palette,
    group: &Group,
    nodes: &[Node],
    delays: &HashMap<String, Option<u64>>,
    error: Option<&str>,
    testing: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(10.0);
            if let Some(err) = error {
                error_banner(ui, p, err);
                ui.add_space(14.0);
            }
            group_header(ui, p, group);
            ui.add_space(14.0);
            if group.all.is_empty() {
                group_empty(ui, p);
                ui.add_space(14.0);
            } else {
                for member in &group.all {
                    let node = nodes.iter().find(|node| &node.tag == member);
                    let meta = node
                        .map(|node| format!("{} · {}:{}", node.kind, node.server, node.port))
                        .unwrap_or_else(|| "代理组".to_owned());
                    member_row(
                        ui,
                        p,
                        group,
                        member,
                        &meta,
                        delays.get(member).copied(),
                        group.now == *member,
                        testing,
                        enabled,
                        action,
                    );
                    ui.add_space(14.0);
                }
            }
            ui.add_space(10.0);
        });
}

fn group_empty(ui: &mut egui::Ui, p: &Palette) {
    let rect = card(ui, p, 116.0);
    let pad = 18.0;
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + pad, rect.top() + 38.0),
        "这个组没有成员",
        egui::FontId::proportional(15.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 66.0),
        egui::Align2::LEFT_CENTER,
        "检查配置里的 selector / urltest",
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
}

fn group_header(ui: &mut egui::Ui, p: &Palette, group: &Group) {
    let rect = card(ui, p, 84.0);
    let pad = 18.0;
    let max_width = rect.width() - pad * 2.0;
    let (tag, font) = fit_text(ui, &display_tag(&group.tag), 18.0, 13.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + pad, rect.center().y - 11.0),
        &tag,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.center().y + 13.0),
        egui::Align2::LEFT_CENTER,
        if group.selectable {
            "手动选择"
        } else {
            "自动选择，只读"
        },
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
}

#[allow(clippy::too_many_arguments)]
fn member_row(
    ui: &mut egui::Ui,
    p: &Palette,
    group: &Group,
    member: &str,
    meta: &str,
    delay: Option<Option<u64>>,
    current: bool,
    testing: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let rect = card(ui, p, 84.0);
    let clickable = group.selectable && !current && enabled;
    let response = ui.interact(
        rect,
        ui.scope_id().with(("group-member", &group.tag, member)),
        if clickable {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if clickable && response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(RADIUS),
            with_alpha(p.on_page, if p.dark { 5 } else { 4 }),
        );
    }
    let pad = 16.0;
    let right_width = 88.0;
    let text_x = rect.left() + pad;
    let max_width = (rect.width() - pad * 2.0 - right_width).max(80.0);
    let (label, font) = fit_text(ui, &display_tag(member), 15.0, 12.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &label,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let (meta, meta_font) = fit_text(ui, meta, 11.5, 10.0, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        meta,
        meta_font,
        p.on_page_variant,
    );
    let right = rect.right() - pad;
    if current {
        let pill = egui::Rect::from_min_size(
            egui::pos2(right - 52.0, rect.center().y - 12.0),
            egui::vec2(52.0, 24.0),
        );
        ui.painter()
            .rect_filled(pill, egui::CornerRadius::same(RADIUS), p.ok_container);
        ui.painter().text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            "当前",
            egui::FontId::proportional(11.0),
            p.on_ok_container,
        );
    } else {
        let (label, color) = match delay {
            Some(Some(ms)) => (
                format!("{ms} ms"),
                if ms < 300 {
                    p.primary
                } else if ms < 1000 {
                    p.warn
                } else {
                    p.error
                },
            ),
            Some(None) => ("超时".to_owned(), p.error),
            None if testing => ("测速中…".to_owned(), p.on_page_variant),
            None => ("—".to_owned(), p.on_page_variant),
        };
        let two_lines = group.selectable && clickable;
        ui.painter().text(
            egui::pos2(
                right,
                if two_lines {
                    rect.center().y - 9.0
                } else {
                    rect.center().y
                },
            ),
            egui::Align2::RIGHT_CENTER,
            &label,
            font_for(&label, 14.0),
            color,
        );
        if two_lines {
            ui.painter().text(
                egui::pos2(right, rect.center().y + 11.0),
                egui::Align2::RIGHT_CENTER,
                "选择",
                egui::FontId::proportional(11.0),
                p.on_page_variant,
            );
        }
    }
    if clickable && response.clicked() {
        *action = Some(UiAction::SelectNode {
            group: group.tag.clone(),
            tag: member.to_owned(),
        });
    }
}

fn draw_group_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let center = rect.center();
    let radius = rect.width() * 0.5 - 1.0;
    let points = [
        egui::pos2(center.x, center.y - radius * 0.7),
        egui::pos2(center.x - radius * 0.75, center.y + radius * 0.6),
        egui::pos2(center.x + radius * 0.75, center.y + radius * 0.6),
    ];
    let stroke = egui::Stroke::new(1.2, color);
    painter.line_segment([points[0], points[1]], stroke);
    painter.line_segment([points[1], points[2]], stroke);
    painter.line_segment([points[2], points[0]], stroke);
    for point in points {
        painter.circle_filled(point, 2.2, color);
    }
}

fn nodes_empty(ui: &mut egui::Ui, p: &Palette, loading: bool) {
    let rect = card(ui, p, 116.0);
    let pad = 18.0;
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + pad, rect.top() + 38.0),
        if loading {
            "正在读取节点…"
        } else {
            "当前配置没有可测速的节点"
        },
        egui::FontId::proportional(15.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 66.0),
        egui::Align2::LEFT_CENTER,
        if loading {
            "稍候即可看到节点列表"
        } else {
            "只列出带服务器地址的出站"
        },
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
}

fn node_row(
    ui: &mut egui::Ui,
    p: &Palette,
    node: &Node,
    delay: Option<Option<u64>>,
    testing: bool,
) {
    let rect = card(ui, p, 84.0);
    let pad = 16.0;
    let text_x = rect.left() + pad;
    let right_width = 84.0;
    let max_width = (rect.width() - pad * 2.0 - right_width).max(80.0);
    let (tag, font) = fit_text(ui, &display_tag(&node.tag), 15.0, 12.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &tag,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let meta = format!("{} · {}:{}", node.kind, node.server, node.port);
    let (meta, meta_font) = fit_text(ui, &meta, 11.5, 10.0, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        meta,
        meta_font,
        p.on_page_variant,
    );
    let (label, color) = match delay {
        Some(Some(ms)) => (
            format!("{ms} ms"),
            if ms < 300 {
                p.primary
            } else if ms < 1000 {
                p.warn
            } else {
                p.error
            },
        ),
        Some(None) => ("超时".to_owned(), p.error),
        None if testing => ("测速中…".to_owned(), p.on_page_variant),
        None => ("—".to_owned(), p.on_page_variant),
    };
    ui.painter().text(
        egui::pos2(rect.right() - pad, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        &label,
        font_for(&label, 15.0),
        color,
    );
}

fn draw_latency_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.7, color);
    for (index, height) in [5.0, 9.5, 14.0].into_iter().enumerate() {
        let x = rect.left() + 4.0 + index as f32 * 5.0;
        painter.line_segment(
            [
                egui::pos2(x, rect.bottom() - 2.0),
                egui::pos2(x, rect.bottom() - 2.0 - height),
            ],
            stroke,
        );
    }
}

fn draw_link_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.7, color);
    let center = rect.center();
    let radius = rect.width() * 0.22;
    painter.circle_stroke(
        center + egui::vec2(-radius * 0.8, radius * 0.8),
        radius,
        stroke,
    );
    painter.circle_stroke(
        center + egui::vec2(radius * 0.8, -radius * 0.8),
        radius,
        stroke,
    );
}

fn profiles_empty(ui: &mut egui::Ui, p: &Palette, loading: bool) {
    let rect = card(ui, p, 116.0);
    let pad = 18.0;
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + pad, rect.top() + 38.0),
        if loading {
            "正在读取配置…"
        } else {
            "还没有配置"
        },
        egui::FontId::proportional(15.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 66.0),
        egui::Align2::LEFT_CENTER,
        if loading {
            "稍候即可看到本机的配置列表"
        } else {
            "点右上角菜单导入第一份配置"
        },
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
}

fn profile_row(
    ui: &mut egui::Ui,
    p: &Palette,
    enabled: bool,
    profile: &Profile,
    action: &mut Option<UiAction>,
) {
    let rect = card(ui, p, 92.0);
    let clickable = enabled && !profile.active;
    let response = ui.interact(
        rect,
        ui.scope_id()
            .with(("profile-row", profile.revision.as_str())),
        if clickable {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if clickable && response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(RADIUS),
            with_alpha(p.on_page, if p.dark { 5 } else { 4 }),
        );
    }
    let pad = 16.0;
    let badge_center = egui::pos2(rect.left() + pad + 24.0, rect.center().y);
    ui.painter().circle_filled(badge_center, 24.0, p.tone2);
    let glyph_color = if profile.active {
        p.primary
    } else if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    draw_profile_glyph(
        ui.painter(),
        egui::Rect::from_center_size(badge_center, egui::vec2(20.0, 20.0)),
        glyph_color,
    );
    let text_x = rect.left() + pad + 60.0;
    let pill_width = if profile.active { 52.0 } else { 36.0 };
    let max_width = (rect.right() - pad - pill_width - 12.0 - text_x).max(60.0);
    let (name, font) = fit_text(ui, &display_tag(&profile.name), 16.0, 13.0, max_width);
    let ink = if enabled || profile.active {
        p.on_page
    } else {
        p.on_page.gamma_multiply(0.38)
    };
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &name,
        font,
        ink,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 12.0),
        egui::Align2::LEFT_CENTER,
        if profile.active {
            "正在使用"
        } else {
            "点击切换"
        },
        egui::FontId::proportional(12.0),
        if enabled || profile.active {
            p.on_page_variant
        } else {
            p.on_page_variant.gamma_multiply(0.38)
        },
    );
    let pill_rect = egui::Rect::from_min_size(
        egui::pos2(rect.right() - pad - pill_width, rect.center().y - 12.0),
        egui::vec2(pill_width, 24.0),
    );
    if profile.active {
        ui.painter()
            .rect_filled(pill_rect, egui::CornerRadius::same(RADIUS), p.ok_container);
        ui.painter().text(
            pill_rect.center(),
            egui::Align2::CENTER_CENTER,
            "当前",
            egui::FontId::proportional(11.0),
            p.on_ok_container,
        );
    } else {
        ui.painter().text(
            pill_rect.center(),
            egui::Align2::CENTER_CENTER,
            "切换",
            egui::FontId::proportional(12.0),
            if clickable {
                p.on_page_variant
            } else {
                p.on_page_variant.gamma_multiply(0.38)
            },
        );
    }
    if clickable && response.clicked() {
        *action = Some(UiAction::UseProfile(profile.revision.clone()));
    }
}

fn about_card(ui: &mut egui::Ui, p: &Palette) {
    let rect = card(ui, p, 92.0);
    let pad = 16.0;
    let badge_center = egui::pos2(rect.left() + pad + 24.0, rect.center().y);
    dodecagon(ui.painter(), badge_center, 24.0, p.primary);
    draw_play_pause(
        ui.painter(),
        badge_center + egui::vec2(1.0, 0.0),
        13.0,
        p.on_primary,
        0.0,
    );
    let text_x = rect.left() + pad + 48.0 + 12.0;
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        "sb4a",
        egui::FontId::proportional(16.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 12.0),
        egui::Align2::LEFT_CENTER,
        format!("Android 管理端 v{} · GPL-3.0", env!("CARGO_PKG_VERSION")),
        egui::FontId::proportional(11.0),
        p.on_page_variant,
    );
    ui.painter().text(
        egui::pos2(rect.right() - pad, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        "sing-box",
        font_for("sing-box", 11.0),
        p.on_page_variant,
    );
}

fn draw_dashboard_icon(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    for dx in [-1.0, 1.0] {
        for dy in [-1.0, 1.0] {
            painter.rect_filled(
                egui::Rect::from_center_size(
                    center + egui::vec2(dx * 5.5, dy * 5.5),
                    egui::vec2(8.0, 8.0),
                ),
                egui::CornerRadius::same(2),
                color,
            );
        }
    }
}

fn draw_settings_icon(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    painter.circle_stroke(center, 5.5, egui::Stroke::new(1.6, color));
    painter.circle_filled(center, 1.8, color);
    for i in 0..8 {
        let angle = i as f32 * std::f32::consts::TAU / 8.0;
        let inner = center + egui::vec2(7.2 * angle.cos(), 7.2 * angle.sin());
        let outer = center + egui::vec2(9.2 * angle.cos(), 9.2 * angle.sin());
        painter.line_segment([inner, outer], egui::Stroke::new(1.6, color));
    }
}

fn nav_dock(
    ui: &mut egui::Ui,
    p: &Palette,
    tab: Tab,
    left_extra: f32,
    right_extra: f32,
    safe_bottom: f32,
    action: &mut Option<UiAction>,
) {
    let panel = ui.max_rect();
    let dock = egui::Rect::from_min_max(
        egui::pos2(
            panel.left() + DOCK_SIDE + left_extra,
            panel.top() + DOCK_TOP,
        ),
        egui::pos2(
            panel.right() - DOCK_SIDE - right_extra,
            panel.bottom() - safe_bottom - DOCK_BOTTOM,
        ),
    );
    soft_shadow(ui.painter(), dock, RADIUS, p);
    ui.painter()
        .rect_filled(dock, egui::CornerRadius::same(RADIUS), p.card);

    let tabs = [Tab::Dashboard, Tab::Profiles, Tab::Settings];
    let cell_width = dock.width() / tabs.len() as f32;
    for (index, item) in tabs.into_iter().enumerate() {
        let cell = egui::Rect::from_min_size(
            egui::pos2(dock.left() + index as f32 * cell_width, dock.top()),
            egui::vec2(cell_width, dock.height()),
        );
        let response = ui.interact(
            cell,
            ui.scope_id().with(("dock-tab", index)),
            egui::Sense::click(),
        );
        let selected = item == tab;
        let color = if selected {
            p.primary
        } else {
            p.on_page_variant
        };
        let icon_center = egui::pos2(cell.center().x, dock.top() + 23.0);
        match item {
            Tab::Dashboard => draw_dashboard_icon(ui.painter(), icon_center, color),
            Tab::Profiles => draw_profile_glyph(
                ui.painter(),
                egui::Rect::from_center_size(icon_center, egui::vec2(18.0, 18.0)),
                color,
            ),
            Tab::Settings => draw_settings_icon(ui.painter(), icon_center, color),
        }
        ui.painter().text(
            egui::pos2(cell.center().x, dock.top() + 45.0),
            egui::Align2::CENTER_CENTER,
            item.title(),
            egui::FontId::proportional(11.0),
            color,
        );
        if response.clicked() && !selected {
            *action = Some(UiAction::Tab(item));
        }
    }
}

fn draw_log_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let frame = egui::Rect::from_center_size(rect.center(), egui::vec2(16.0, 14.0));
    painter.rect_stroke(
        frame,
        egui::CornerRadius::same(4),
        egui::Stroke::new(1.3, color),
        egui::epaint::StrokeKind::Inside,
    );
    let x = frame.left() + 4.0;
    let y = frame.top() + 4.0;
    painter.line_segment(
        [egui::pos2(x, y), egui::pos2(x + 3.0, y + 2.0)],
        egui::Stroke::new(1.3, color),
    );
    painter.line_segment(
        [egui::pos2(x + 3.0, y + 2.0), egui::pos2(x, y + 4.0)],
        egui::Stroke::new(1.3, color),
    );
    painter.line_segment(
        [egui::pos2(x + 5.0, y + 4.0), egui::pos2(x + 9.0, y + 4.0)],
        egui::Stroke::new(1.3, color),
    );
}

fn draw_import_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.4, color);
    let page = egui::Rect::from_center_size(rect.center(), egui::vec2(13.0, 16.0));
    painter.rect_stroke(
        page,
        egui::CornerRadius::same(2),
        stroke,
        egui::epaint::StrokeKind::Inside,
    );
    let x = page.center().x;
    let top = page.top() + 4.0;
    let bottom = page.bottom() - 5.0;
    painter.line_segment([egui::pos2(x, top), egui::pos2(x, bottom)], stroke);
    painter.line_segment(
        [egui::pos2(x - 3.0, bottom - 3.0), egui::pos2(x, bottom)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(x, bottom), egui::pos2(x + 3.0, bottom - 3.0)],
        stroke,
    );
}

fn draw_export_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.4, color);
    let page = egui::Rect::from_center_size(rect.center(), egui::vec2(13.0, 16.0));
    painter.rect_stroke(
        page,
        egui::CornerRadius::same(2),
        stroke,
        egui::epaint::StrokeKind::Inside,
    );
    let x = page.center().x;
    let top = page.top() + 5.0;
    let bottom = page.bottom() - 4.0;
    painter.line_segment([egui::pos2(x, top), egui::pos2(x, bottom)], stroke);
    painter.line_segment([egui::pos2(x - 3.0, top + 3.0), egui::pos2(x, top)], stroke);
    painter.line_segment([egui::pos2(x, top), egui::pos2(x + 3.0, top + 3.0)], stroke);
}

fn draw_profile_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.4, color);
    for (i, offset) in [3.0f32, 9.5, 16.0].into_iter().enumerate() {
        let y = rect.top() + offset;
        painter.circle_filled(egui::pos2(rect.left() + 3.5, y), 1.3, color);
        painter.line_segment(
            [
                egui::pos2(rect.left() + 8.0, y),
                egui::pos2(rect.right() - 3.0 - i as f32 * 2.0, y),
            ],
            stroke,
        );
    }
}

fn draw_share_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let top = egui::pos2(rect.center().x, rect.top() + 3.0);
    let left = egui::pos2(rect.left() + 3.0, rect.bottom() - 3.0);
    let right = egui::pos2(rect.right() - 3.0, rect.bottom() - 3.0);
    let stroke = egui::Stroke::new(1.4, color);
    painter.line_segment([top, left], stroke);
    painter.line_segment([top, right], stroke);
    for point in [top, left, right] {
        painter.circle_filled(point, 2.4, color);
    }
}

fn draw_ruleset_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.4, color);
    let left = rect.left() + 2.0;
    let right = rect.right() - 2.0;
    let bottom = rect.bottom() - 2.0;
    let shoulder = rect.center().y + 2.0;
    painter.line_segment(
        [egui::pos2(left, shoulder), egui::pos2(left, bottom)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(left, bottom), egui::pos2(right, bottom)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(right, bottom), egui::pos2(right, shoulder)],
        stroke,
    );
    let x = rect.center().x;
    let top = rect.top() + 2.0;
    let tip = rect.center().y;
    painter.line_segment([egui::pos2(x, top), egui::pos2(x, tip)], stroke);
    painter.line_segment([egui::pos2(x - 3.0, tip - 3.0), egui::pos2(x, tip)], stroke);
    painter.line_segment([egui::pos2(x, tip), egui::pos2(x + 3.0, tip - 3.0)], stroke);
}

fn log_line_color(p: &Palette, line: &str) -> egui::Color32 {
    if line.contains("ERROR") {
        p.error
    } else if line.contains("WARN") {
        p.warn
    } else {
        p.on_page_variant
    }
}

fn log_card(ui: &mut egui::Ui, p: &Palette, logs: &str, error: Option<&str>) {
    let height = (ui.available_height() - 8.0).max(240.0);
    let rect = card(ui, p, height);
    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 18.0, rect.top() + 16.0),
        egui::pos2(rect.right() - 18.0, rect.bottom() - 16.0),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_width(inner.width());
            let (header_rect, _) =
                ui.allocate_exact_size(egui::vec2(inner.width(), 24.0), egui::Sense::hover());
            let glyph_rect = egui::Rect::from_center_size(
                egui::pos2(header_rect.left() + 9.0, header_rect.center().y),
                egui::vec2(18.0, 18.0),
            );
            draw_log_glyph(ui.painter(), glyph_rect, p.on_page_variant);
            text_semibold(
                ui.painter(),
                egui::pos2(header_rect.left() + 22.0, header_rect.center().y),
                "最近 300 行",
                egui::FontId::proportional(14.0),
                p.on_page,
                egui::Align2::LEFT_CENTER,
            );
            ui.add_space(8.0);
            ui.style_mut().spacing.scroll.fade.strength = 0.0;
            let scroll_height = (inner.height() - 32.0).max(80.0);
            egui::ScrollArea::vertical()
                .max_height(scroll_height)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if logs.is_empty() {
                        let empty = if error.is_some() {
                            "日志读取失败"
                        } else {
                            "暂无日志"
                        };
                        ui.label(
                            egui::RichText::new(empty)
                                .size(12.0)
                                .color(p.on_page_variant),
                        );
                    } else {
                        for line in logs.lines() {
                            let color = log_line_color(p, line);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(line)
                                        .monospace()
                                        .size(11.0)
                                        .color(color),
                                )
                                .wrap()
                                .selectable(false),
                            );
                        }
                    }
                });
        },
    );
}

struct CmdResult {
    stdout: String,
    stderr: String,
    success: bool,
}

fn run_su_with_input(cmd: &str, input: Option<Vec<u8>>) -> CmdResult {
    use std::io::Write;
    use std::process::Stdio;

    let su = if std::path::Path::new("/system/bin/su").exists() {
        "/system/bin/su"
    } else {
        "su"
    };
    let mut command = std::process::Command::new(su);
    command
        .arg("-c")
        .arg(cmd)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            return CmdResult {
                stdout: String::new(),
                stderr: format!("无法执行 su：{err}"),
                success: false,
            };
        }
    };
    if let Some(input) = input {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&input);
        }
    }
    match child.wait_with_output() {
        Ok(out) => CmdResult {
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            success: out.status.success(),
        },
        Err(err) => CmdResult {
            stdout: String::new(),
            stderr: format!("无法执行 su：{err}"),
            success: false,
        },
    }
}

#[derive(Clone, Deserialize)]
struct IpInfo {
    #[serde(default)]
    ip: String,
    #[serde(default)]
    country: String,
}

#[derive(Clone, Deserialize)]
struct Node {
    #[serde(default)]
    tag: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    server: String,
    #[serde(default)]
    port: u16,
}

#[derive(Clone, Deserialize)]
struct Group {
    #[serde(default)]
    tag: String,
    #[serde(default)]
    now: String,
    #[serde(default)]
    all: Vec<String>,
    #[serde(default)]
    selectable: bool,
}

#[derive(Deserialize)]
struct NodesPayload {
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct SelectPayload {
    #[serde(default)]
    group: String,
    #[serde(default)]
    now: String,
}

#[derive(Deserialize)]
struct DelaysPayload {
    #[serde(default)]
    results: Vec<DelayResult>,
}

#[derive(Deserialize)]
struct DelayResult {
    #[serde(default)]
    tag: String,
    #[serde(default)]
    delay: Option<u64>,
}

#[derive(Clone, Deserialize)]
struct Profile {
    revision: String,
    name: String,
    active: bool,
}

#[derive(Clone, Default, Deserialize)]
struct SubUserInfo {
    #[serde(default)]
    upload: u64,
    #[serde(default)]
    download: u64,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    expire: u64,
}

#[derive(Clone, Deserialize)]
struct Subscription {
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    template: String,
    #[serde(default)]
    revision: String,
    #[serde(default)]
    nodes: u64,
    #[serde(default)]
    active: bool,
    #[serde(rename = "updatedAt", default)]
    updated_at: u64,
    #[serde(default)]
    userinfo: Option<SubUserInfo>,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize)]
struct SubscriptionsPayload {
    #[serde(default)]
    subscriptions: Vec<Subscription>,
}

#[derive(Deserialize)]
struct SubUpdateFailure {
    #[serde(default)]
    error: String,
}

#[derive(Deserialize)]
struct SubUpdateAllPayload {
    #[serde(default)]
    failed: Vec<SubUpdateFailure>,
}

#[derive(Clone, Deserialize)]
struct RulesetInfo {
    #[serde(default)]
    tag: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    cached: bool,
    #[serde(default)]
    bytes: u64,
}

#[derive(Deserialize)]
struct RulesetsPayload {
    #[serde(default)]
    rulesets: Vec<RulesetInfo>,
}

#[derive(Clone, Deserialize)]
struct ExportFile {
    name: String,
    #[serde(default)]
    bytes: u64,
}

#[derive(Deserialize)]
struct ExportsPayload {
    #[serde(default)]
    files: Vec<ExportFile>,
}

#[derive(Clone, Deserialize)]
struct ShareInfo {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    refresh: bool,
}

#[derive(Deserialize)]
struct ProfilesPayload {
    #[serde(default)]
    profiles: Vec<Profile>,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    state: Option<State>,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct State {
    #[serde(default)]
    phase: String,
    #[serde(default)]
    revision: String,
    #[serde(default)]
    profile_name: String,
    #[serde(default)]
    stats: Option<Stats>,
}

/// The core process's resident set and the anonymous slice of it: the code
/// pages are the bulk of RSS, the heap and buffers are what the core actually
/// uses for traffic.
#[derive(Clone, Copy)]
struct CoreMem {
    process: u64,
    data: Option<u64>,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Stats {
    #[serde(default)]
    tx: u64,
    #[serde(default)]
    rx: u64,
}

fn parse_status(stdout: &str) -> Result<(Envelope, bool, Option<bool>, Option<CoreMem>), String> {
    let (status_part, rest) = stdout
        .split_once("__SB4A_AUTOSTART__")
        .unwrap_or((stdout, ""));
    let (autostart_part, rest) = rest.split_once("__SB4A_CORE_MEM__").unwrap_or((rest, ""));
    let (mem_part, night_part) = rest.split_once("__SB4A_NIGHT__").unwrap_or((rest, ""));
    let status_part = status_part.trim();
    let json_start = status_part
        .find('{')
        .ok_or_else(|| format!("没有 JSON 输出：{status_part}"))?;
    let envelope = serde_json::from_str(&status_part[json_start..])
        .map_err(|err| format!("状态解析失败：{err}"))?;
    let autostart = serde_json::from_str::<serde_json::Value>(autostart_part.trim())
        .ok()
        .and_then(|value| value.get("autoStart").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    let core_mem = {
        let mut values = mem_part.split_whitespace();
        let process = values
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|kb| *kb > 0);
        let data = values
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|kb| *kb > 0);
        process.map(|process| CoreMem {
            process: process.saturating_mul(1024),
            data: data.map(|data| data.saturating_mul(1024)),
        })
    };
    let night = night_part
        .split(':')
        .nth(1)
        .map(str::trim)
        .and_then(|value| match value {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        });
    Ok((envelope, autostart, night, core_mem))
}

fn parse_profiles(stdout: &str) -> Result<Vec<Profile>, String> {
    let payload: ProfilesPayload =
        serde_json::from_str(stdout.trim()).map_err(|err| format!("配置列表解析失败：{err}"))?;
    Ok(payload.profiles)
}

fn parse_rulesets(stdout: &str) -> Result<Vec<RulesetInfo>, String> {
    let payload: RulesetsPayload =
        serde_json::from_str(stdout.trim()).map_err(|err| format!("规则集列表解析失败：{err}"))?;
    Ok(payload.rulesets)
}

fn parse_exports(stdout: &str) -> Result<Vec<ExportFile>, String> {
    let payload: ExportsPayload =
        serde_json::from_str(stdout.trim()).map_err(|err| format!("文件列表解析失败：{err}"))?;
    Ok(payload.files)
}

fn parse_share(stdout: &str) -> Result<ShareInfo, String> {
    serde_json::from_str(stdout.trim()).map_err(|err| format!("热点共享状态解析失败：{err}"))
}

fn known_error_text(message: &str) -> Option<&'static str> {
    Some(match message {
        "arguments_invalid" => "命令参数不正确",
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用",
        "cgroup_unavailable" => "系统不支持独立 cgroup",
        "cgroup_move_failed" => "无法迁移核心进程",
        "config_missing" => "还没有配置",
        "config_invalid" => "配置校验失败",
        "snapshot_invalid" => "配置格式无效",
        "snapshot_too_large" => "配置超过 8 MB，模块无法导入",
        "trailing_input" => "输入包含多余内容",
        "revision_invalid" => "配置不存在或已失效",
        "revision_conflict" => "配置已被其他操作修改，请刷新",
        "current_invalid" => "当前配置状态异常",
        "too_many_files" => "配置包含过多文件",
        "unsafe_path" => "配置包含不安全的路径",
        "file_too_large" => "配置里的文件过大",
        "files_too_large" => "配置里的文件总量过大",
        "unsafe_directory" => "配置包含不安全的目录",
        "unsafe_config_path" => "配置包含不可移植的路径",
        "config_resource_missing" => "配置引用的文件缺失",
        "dns_required" => "配置缺少 DNS 设置",
        "app_path_not_portable" => "配置包含不可移植的 App 路径",
        "plugin_unsupported" => "配置包含不支持的插件",
        "plugin_invalid" => "插件配置无效",
        "plugin_config_missing" => "插件配置文件缺失",
        "plugin_cert_missing" => "插件证书缺失",
        "module_busy" => "模块正忙，请稍后再试",
        "module_disabled_or_missing" => "模块已禁用或文件缺失",
        "state_write_failed" => "无法写入模块状态，请检查存储空间",
        "supervisor_start_failed" => "无法启动后台服务",
        "core_start_failed" => "核心启动失败，请查看日志",
        "core_identity_failed" => "核心进程身份异常",
        "startup_timeout" => "核心启动超时",
        "cleanup_timeout_no_restart" => "停止核心超时",
        "cleanup_required" => "上次核心未清理干净，请重试",
        "retry_limit_reached" => "核心反复退出，已停止重试",
        "rollback_missing" => "备份配置缺失",
        "rollback_invalid" => "配置备份无效",
        "boot_timeout" => "开机启动超时",
        "boot_settings_invalid" => "开机设置无效",
        "process_dead" => "进程已退出",
        "stat_invalid" => "状态数据无效",
        "pid_invalid" => "进程号无效",
        "ruleset_unknown" => "未知或无效的规则集",
        "ruleset_fetch_failed" => "规则集下载失败，请检查网络",
        "ruleset_corrupt" => "规则集文件损坏，请重试",
        "ruleset_url_invalid" => "规则集地址无效",
        "ip_lookup_failed" => "出口 IP 查询失败",
        "clash_unavailable" => "核心未运行，无法连接 Clash API",
        "node_select_failed" => "节点切换失败",
        "subscription_not_found" => "订阅不存在，请刷新",
        "subscription_invalid" => "名称或链接无效",
        "subscription_fetch_failed" => "拉取订阅失败，请检查链接和网络",
        "subscription_format_unsupported" => "订阅格式不支持",
        "subscription_convert_failed" => "订阅里没有可用的节点",
        "subscription_active" => "订阅正在使用，请先切换到其他配置",
        "template_invalid" => "配置模板无效",
        "share_routing_failed" => "防火墙规则安装失败",
        "share_disabled" => "热点共享未开启",
        "share_not_running" => "核心未运行，无法重新应用共享",
        "dns_routing_failed" => "系统 DNS 接管失败，域名解析可能被投毒",
        "module_operation_failed" => "模块操作失败",
        _ => return None,
    })
}

fn unknown_error_text(message: &str, prefix: &str) -> String {
    match known_error_text(message) {
        Some(text) => text.to_owned(),
        None => format!("{prefix}：{message}"),
    }
}

fn share_error_text(message: &str) -> String {
    match message {
        "config_missing" => "还没有配置，无法开启热点共享".to_owned(),
        "config_invalid" => "配置校验失败，热点共享没有开启".to_owned(),
        "core_start_failed" => "核心启动失败，热点共享没有开启".to_owned(),
        "startup_timeout" => "核心启动超时，热点共享没有开启".to_owned(),
        "share_routing_failed" => "防火墙规则安装失败，热点共享未生效".to_owned(),
        "share_disabled" => "热点共享未开启，无法重新应用".to_owned(),
        "share_not_running" => "核心未运行，无法重新应用共享".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        _ => unknown_error_text(message, "共享操作失败"),
    }
}

fn share_error_transient(code: &str) -> bool {
    matches!(
        code,
        "module_busy" | "root_required" | "share_not_running" | "module_operation_failed"
    )
}

fn control_error_text(message: &str) -> String {
    match message {
        "config_missing" => "还没有配置，无法启动核心".to_owned(),
        "config_invalid" => "配置校验失败，无法启动核心".to_owned(),
        "cgroup_unavailable" => "系统限制，无法运行操作".to_owned(),
        "cgroup_move_failed" => "无法迁移核心进程".to_owned(),
        _ => unknown_error_text(message, "操作失败"),
    }
}

fn export_error_text(message: &str) -> String {
    match message {
        "state_write_failed" => "无法写入 Download/sb4a，请检查存储空间".to_owned(),
        "config_missing" => "还没有可以导出的配置".to_owned(),
        "revision_invalid" => "配置不存在或已失效".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        _ => unknown_error_text(message, "导出失败"),
    }
}

fn parse_subscriptions(stdout: &str) -> Result<Vec<Subscription>, String> {
    let payload: SubscriptionsPayload =
        serde_json::from_str(stdout.trim()).map_err(|err| format!("订阅列表解析失败：{err}"))?;
    Ok(payload.subscriptions)
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn subscription_error_text(message: &str) -> String {
    match message {
        "subscription_not_found" => "订阅不存在，请刷新".to_owned(),
        "subscription_invalid" => "名称或链接无效（名称可能已被配置占用）".to_owned(),
        "subscription_fetch_failed" => "拉取订阅失败，请检查链接和网络".to_owned(),
        "subscription_format_unsupported" => "订阅格式不支持".to_owned(),
        "subscription_convert_failed" => "订阅里没有可用的节点".to_owned(),
        "subscription_active" => "订阅正在使用，请先切换到其他配置".to_owned(),
        "template_invalid" => "配置模板无效".to_owned(),
        "config_invalid" => "生成的配置未通过核心校验".to_owned(),
        "config_resource_missing" => "模板引用的文件缺失".to_owned(),
        "app_path_not_portable" | "unsafe_config_path" => "模板包含不可移植的路径".to_owned(),
        "ruleset_fetch_failed" => "规则集下载失败，请检查网络".to_owned(),
        "snapshot_too_large" => "订阅生成的配置过大".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        _ => unknown_error_text(message, "订阅操作失败"),
    }
}

fn updated_ago(timestamp: u64) -> String {
    if timestamp == 0 {
        return "尚未更新".to_owned();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let diff = now.saturating_sub(timestamp);
    match diff {
        0..=59 => "刚刚更新".to_owned(),
        60..=3599 => format!("{} 分钟前更新", diff / 60),
        3600..=86399 => format!("{} 小时前更新", diff / 3600),
        _ => format!("{} 天前更新", diff / 86400),
    }
}

fn display_sub_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "—".to_owned();
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(rest)
        .rsplit('@')
        .next()
        .unwrap_or(rest);
    if host.is_empty() {
        "—".to_owned()
    } else {
        format!("{scheme}://{host}")
    }
}

fn sub_traffic(userinfo: Option<&SubUserInfo>) -> String {
    let Some(info) = userinfo else {
        return "—".to_owned();
    };
    if info.total == 0 {
        return "—".to_owned();
    }
    format!(
        "{} / {}",
        fmt_bytes(info.upload.saturating_add(info.download)),
        fmt_bytes(info.total)
    )
}

fn sub_expiry(userinfo: Option<&SubUserInfo>) -> String {
    let Some(info) = userinfo else {
        return "—".to_owned();
    };
    if info.expire == 0 {
        return "不限".to_owned();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    if info.expire <= now {
        return "已到期".to_owned();
    }
    format!("{} 天后到期", (info.expire - now) / 86400)
}

fn parse_nodes(stdout: &str) -> Result<(Vec<Node>, Vec<Group>), String> {
    let payload: NodesPayload =
        serde_json::from_str(stdout.trim()).map_err(|err| format!("节点列表解析失败：{err}"))?;
    Ok((payload.nodes, payload.groups))
}

fn parse_delays(stdout: &str) -> Result<HashMap<String, Option<u64>>, String> {
    let payload: DelaysPayload =
        serde_json::from_str(stdout.trim()).map_err(|err| format!("测速结果解析失败：{err}"))?;
    Ok(payload
        .results
        .into_iter()
        .map(|result| (result.tag, result.delay))
        .collect())
}

fn select_error_text(message: &str) -> String {
    match message {
        "clash_unavailable" => "核心未运行，无法切换节点".to_owned(),
        "node_select_failed" => "该节点无法选择，请刷新后重试".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        _ => unknown_error_text(message, "切换失败"),
    }
}

fn nodes_error_text(message: &str) -> String {
    match message {
        "clash_unavailable" => "核心未运行，无法测速".to_owned(),
        "config_missing" => "还没有配置，无法测速".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        _ => unknown_error_text(message, "测速失败"),
    }
}

fn profile_error_text(message: &str) -> String {
    match message {
        "revision_invalid" => "配置不存在或已失效".to_owned(),
        "rollback_invalid" => "配置文件已丢失，无法切换".to_owned(),
        "current_invalid" => "当前配置状态异常".to_owned(),
        "config_missing" => "还没有配置".to_owned(),
        "revision_conflict" => "配置已被其他操作修改，请刷新".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        _ => unknown_error_text(message, "操作失败"),
    }
}

fn ruleset_error_text(message: &str) -> String {
    match message {
        "ruleset_fetch_failed" => "规则集下载失败，请检查网络".to_owned(),
        "ruleset_corrupt" => "规则集文件损坏，请重试".to_owned(),
        "ruleset_url_invalid" => "规则集地址无效".to_owned(),
        "ruleset_unknown" => "未知或无效的规则集".to_owned(),
        "config_missing" => "还没有配置，无法更新规则集".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        _ => unknown_error_text(message, "更新失败"),
    }
}

fn error_text(result: &CmdResult) -> String {
    let stderr = result.stderr.trim();
    let stdout = result.stdout.trim();
    if stderr.to_ascii_lowercase().contains("permission denied") {
        return "需要 root 权限：请在 APatch 中允许本应用".to_owned();
    }
    let message = if stderr.is_empty() { stdout } else { stderr };
    let code = message.strip_prefix("error: ").unwrap_or(message);
    if let Some(text) = known_error_text(code) {
        return text.to_owned();
    }
    if message.is_empty() {
        "命令失败，没有输出".to_owned()
    } else {
        message.to_owned()
    }
}

fn cli_error(result: &CmdResult) -> String {
    if let Ok(envelope) = serde_json::from_str::<Envelope>(result.stdout.trim()) {
        if let Some(error) = envelope.error {
            return error;
        }
    }
    // Raw-output commands report `error: <code>` on stderr, not an envelope.
    let stderr = result.stderr.trim();
    let stdout = result.stdout.trim();
    if stderr.to_ascii_lowercase().contains("permission denied") {
        return "root_required".to_owned();
    }
    let message = if stderr.is_empty() { stdout } else { stderr };
    let code = message.strip_prefix("error: ").unwrap_or(message);
    if code.is_empty() {
        "module_operation_failed".to_owned()
    } else {
        code.to_owned()
    }
}

fn import_error_text(message: &str) -> String {
    match message {
        "config_invalid" => "配置不是有效的 sing-box 配置".to_owned(),
        "snapshot_invalid" => "配置格式无效".to_owned(),
        "snapshot_too_large" => "配置超过 8 MB，模块无法导入".to_owned(),
        "config_missing" => "配置缺少必要内容".to_owned(),
        "config_resource_missing" => "配置引用的文件缺失".to_owned(),
        "dns_required" => "配置缺少 DNS 设置".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        "core_start_failed" => "配置已保存，但核心启动失败".to_owned(),
        "startup_timeout" => "配置已保存，但核心启动超时".to_owned(),
        _ => unknown_error_text(message, "导入失败"),
    }
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn fmt_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
