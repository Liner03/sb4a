// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal Android front-end for the sb4a root module.
//!
//! The module stays CLI-first: this app only runs the existing `sb4a` binary
//! through `su` and renders its JSON. No core logic is duplicated here.
//!
//! The visual language is Material 3: tonal surfaces, a green seed colour,
//! one native navigation bar, grouped list rows and a large status control.
//! The dashboard composition follows the conventional VPN console.

#![cfg(target_os = "android")]

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use eframe::epaint::text::{FontInsert, InsertFontFamily};
use eframe::{App, Frame, NativeOptions};
use serde::Deserialize;
use winit::platform::android::activity::AndroidApp;

const SB4A: &str = "/data/adb/modules/sb4a/bin/sb4a";
const SHARE_REFRESH_EVERY: Duration = Duration::from_secs(10);
const IP_REFRESH_EVERY: Duration = Duration::from_secs(60);
/// Bridge request ids at or above this range belong to the exit-IP lane.
const IP_ID_BASE: u64 = 1_000_000;
/// Prefilled when the config has no explicit `hostname`; the CLI uses the same
/// value when it appends an endpoint.
const TAILSCALE_DEFAULT_HOSTNAME: &str = "sb4a";

fn bridge_args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}
/// Matches the CLI's `MAX_CONFIG_BYTES`; bigger clipboard text is rejected
/// before it crosses the `su` pipe.
const MAX_IMPORT_BYTES: usize = 8 << 20;
const RADIUS: u8 = 20;
const GROUP_RADIUS: u8 = 16;
const NAV_HEIGHT: f32 = 80.0;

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
    on_error: egui::Color32,
    outline: egui::Color32,
    outline_variant: egui::Color32,
}

impl Palette {
    fn light() -> Self {
        let primary = egui::Color32::from_rgb(0, 109, 59);
        Self {
            dark: false,
            page: egui::Color32::from_rgb(247, 251, 244),
            card: egui::Color32::WHITE,
            tone: egui::Color32::from_rgb(237, 244, 234),
            tone2: egui::Color32::from_rgb(225, 233, 222),
            on_page: egui::Color32::from_rgb(25, 29, 24),
            on_page_variant: egui::Color32::from_rgb(65, 73, 65),
            primary,
            on_primary: egui::Color32::WHITE,
            ok_container: egui::Color32::from_rgb(166, 242, 188),
            on_ok_container: egui::Color32::from_rgb(0, 33, 14),
            warn: egui::Color32::from_rgb(106, 78, 0),
            warn_container: egui::Color32::from_rgb(255, 223, 154),
            on_warn_container: egui::Color32::from_rgb(42, 28, 0),
            error: egui::Color32::from_rgb(186, 26, 26),
            error_container: egui::Color32::from_rgb(255, 218, 214),
            on_error_container: egui::Color32::from_rgb(65, 0, 2),
            on_error: egui::Color32::WHITE,
            outline: egui::Color32::from_rgb(113, 121, 112),
            outline_variant: egui::Color32::from_rgb(193, 201, 191),
        }
    }

    fn dark() -> Self {
        let primary = egui::Color32::from_rgb(127, 219, 156);
        Self {
            dark: true,
            page: egui::Color32::from_rgb(15, 21, 17),
            card: egui::Color32::from_rgb(26, 33, 27),
            tone: egui::Color32::from_rgb(36, 44, 37),
            tone2: egui::Color32::from_rgb(47, 56, 47),
            on_page: egui::Color32::from_rgb(225, 230, 221),
            on_page_variant: egui::Color32::from_rgb(191, 201, 190),
            primary,
            on_primary: egui::Color32::from_rgb(0, 57, 29),
            ok_container: egui::Color32::from_rgb(0, 82, 44),
            on_ok_container: egui::Color32::from_rgb(166, 242, 188),
            warn: egui::Color32::from_rgb(245, 200, 76),
            warn_container: egui::Color32::from_rgb(88, 66, 0),
            on_warn_container: egui::Color32::from_rgb(255, 223, 154),
            error: egui::Color32::from_rgb(255, 180, 171),
            error_container: egui::Color32::from_rgb(147, 0, 10),
            on_error_container: egui::Color32::from_rgb(255, 218, 214),
            on_error: egui::Color32::from_rgb(105, 0, 5),
            outline: egui::Color32::from_rgb(139, 147, 138),
            outline_variant: egui::Color32::from_rgb(65, 73, 65),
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

const OWN_PACKAGE: &str = "cc.lin.sb4a";

#[derive(Clone)]
struct InstalledApp {
    package: String,
    label: String,
    system: bool,
    /// Saved in apps.json but not installed for the current user.
    stale: bool,
    search: String,
}

/// Heuristic for the 排除国内应用 preset: apps with a Chinese label or a
/// known Chinese package prefix, minus foreign vendors whose labels are
/// localized on zh-CN.
fn is_domestic_app(app: &InstalledApp) -> bool {
    const FOREIGN_PREFIXES: &[&str] = &[
        "com.google.",
        "com.android.",
        "com.microsoft.",
        "com.samsung.",
        "com.apple.",
        "com.sony.",
        "com.sec.",
        "com.amazon.",
        "com.spotify.",
        "com.netflix.",
        "com.facebook.",
        "com.instagram.",
        "com.whatsapp",
        "com.twitter.",
        "com.linkedin.",
        "com.reddit.",
        "com.pinterest.",
        "com.snapchat.",
        "com.airbnb.",
        "com.uber",
        "com.booking.",
        "com.tripadvisor.",
        "com.ebay.",
        "com.dropbox.",
        "com.adobe.",
        "com.duolingo.",
        "com.zhiliaoapp",
        "com.termux",
        "com.tailscale.",
        "com.github.",
        "org.telegram.",
        "com.discord.",
        "com.valvesoftware.",
        "com.binance.",
        "io.metamask",
        "org.mozilla.",
        "com.brave.",
        "com.vivaldi.",
        "com.opera.",
        "com.paypal.",
    ];
    const DOMESTIC_PREFIXES: &[&str] = &[
        "cn.",
        "com.tencent.",
        "com.taobao.",
        "com.tmall.",
        "com.alibaba.",
        "com.eg.android.AlipayGphone",
        "com.sankuai.",
        "me.ele",
        "com.jingdong.",
        "com.xunmeng.",
        "com.ss.android.",
        "com.baidu.",
        "com.netease.",
        "com.sina.",
        "com.zhihu.",
        "com.autonavi.",
        "com.didiglobal.",
        "com.ctrip.",
        "com.qiyi.",
        "com.youku.",
        "com.kuaishou.",
        "com.bytedance.",
        "com.unionpay.",
        "com.icbc.",
        "cmb.",
        "tv.danmaku.",
        "com.wudaokou.",
        "com.dianping.",
        "com.coolapk.",
        "com.xiaomi.",
        "com.miui.",
    ];
    if app.stale {
        return false;
    }
    let package = app.package.as_str();
    if FOREIGN_PREFIXES
        .iter()
        .any(|prefix| package.starts_with(prefix))
    {
        return false;
    }
    app.label.chars().any(|c| {
        matches!(
            c as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        )
    }) || DOMESTIC_PREFIXES
        .iter()
        .any(|prefix| package.starts_with(prefix))
}

#[derive(Clone, Default, Deserialize)]
struct AppFilter {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    packages: Vec<String>,
    #[serde(default)]
    applicable: Option<bool>,
    #[serde(default)]
    resolved: Option<usize>,
}

fn parse_app_filter(stdout: &str) -> Result<AppFilter, String> {
    serde_json::from_str(stdout.trim()).map_err(|err| format!("应用分流设置解析失败：{err}"))
}

/// List installed apps with their launcher labels through PackageManager.
/// `QUERY_ALL_PACKAGES` in the manifest makes every package visible.
fn installed_apps(app: &AndroidApp) -> Result<Vec<InstalledApp>, String> {
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }
        .map_err(|_| "无法连接 Android 运行时".to_owned())?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|_| "无法读取应用列表".to_owned())?;
    let activity = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr().cast()) };
    let result = (|| -> jni::errors::Result<Vec<InstalledApp>> {
        env.with_local_frame(16, |env| -> jni::errors::Result<Vec<InstalledApp>> {
            let pm = env
                .call_method(
                    &activity,
                    "getPackageManager",
                    "()Landroid/content/pm/PackageManager;",
                    &[],
                )?
                .l()?;
            let list = env
                .call_method(
                    &pm,
                    "getInstalledApplications",
                    "(I)Ljava/util/List;",
                    &[jni::objects::JValue::Int(0)],
                )?
                .l()?;
            let size = env.call_method(&list, "size", "()I", &[])?.i()?;
            let mut apps = Vec::with_capacity(size.max(0) as usize);
            for index in 0..size {
                let entry =
                    env.with_local_frame(8, |env| -> jni::errors::Result<InstalledApp> {
                        let info = env
                            .call_method(
                                &list,
                                "get",
                                "(I)Ljava/lang/Object;",
                                &[jni::objects::JValue::Int(index)],
                            )?
                            .l()?;
                        let package_obj = env
                            .get_field(&info, "packageName", "Ljava/lang/String;")?
                            .l()?;
                        let package_str = jni::objects::JString::from(package_obj);
                        let package: String = env.get_string(&package_str)?.into();
                        let label_obj = env
                            .call_method(
                                &pm,
                                "getApplicationLabel",
                                "(Landroid/content/pm/ApplicationInfo;)Ljava/lang/CharSequence;",
                                &[jni::objects::JValue::Object(&info)],
                            )?
                            .l()?;
                        let label = if label_obj.is_null() {
                            package.clone()
                        } else {
                            let label_str = env
                                .call_method(&label_obj, "toString", "()Ljava/lang/String;", &[])?
                                .l()?;
                            let label_str = jni::objects::JString::from(label_str);
                            match env.get_string(&label_str) {
                                Ok(value) => value.into(),
                                Err(_) => {
                                    let _ = env.exception_clear();
                                    package.clone()
                                }
                            }
                        };
                        // ApplicationInfo.FLAG_SYSTEM
                        let flags = env.get_field(&info, "flags", "I")?.i()?;
                        let search = format!("{} {}", label.to_lowercase(), package.to_lowercase());
                        Ok(InstalledApp {
                            package,
                            label,
                            system: flags & 1 != 0,
                            stale: false,
                            search,
                        })
                    })?;
                apps.push(entry);
            }
            Ok(apps)
        })
    })();
    std::mem::forget(activity);
    match result {
        Ok(mut apps) => {
            // `android` is a framework package name; apps set rejects names
            // without a dot, so leave such rows out of the picker.
            apps.retain(|app| app.package.contains('.'));
            apps.sort_by_cached_key(|app| {
                (app.system, app.label.to_lowercase(), app.package.clone())
            });
            Ok(apps)
        }
        Err(err) => {
            log::warn!("failed to list installed apps: {err}");
            let _ = env.exception_clear();
            Err("读取应用列表失败".to_owned())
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
    visuals.weak_text_color = Some(p.on_page_variant);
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ManageSection {
    Profiles,
    Subscriptions,
    Nodes,
}

impl ManageSection {
    fn title(self) -> &'static str {
        match self {
            ManageSection::Profiles => "配置",
            ManageSection::Subscriptions => "订阅",
            ManageSection::Nodes => "节点",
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

enum BridgeEvent {
    Ready(u64),
    Result { id: u64, result: CmdResult },
    Closed(u64),
}

#[derive(Clone, Copy)]
enum Haptic {
    Click,
    Confirm,
    Reject,
}

struct Sb4aApp {
    events_tx: Sender<BridgeEvent>,
    events_rx: Receiver<BridgeEvent>,
    /// Only the newest pushed status matters; queueing them grows without
    /// bound while the activity is paused.
    latest_status: Arc<Mutex<Option<(u64, String)>>>,
    bridge_tx: Option<Sender<String>>,
    bridge_child: Option<Child>,
    bridge_gen: u64,
    bridge_ready: bool,
    bridge_started: Instant,
    cmd_gen: u64,
    pending_gen: u64,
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
    toast: Option<String>,
    toast_at: Instant,
    toast_seq: u64,
    status: Option<State>,
    core_mem: Option<CoreMem>,
    autostart: bool,
    logs: String,
    last_error: Option<String>,
    started: bool,
    refresh_logs_next: bool,
    refresh_profiles_next: bool,
    theme: egui::Theme,
    android_app: AndroidApp,
    top_extra: f32,
    safe_bottom: f32,
    left_extra: f32,
    right_extra: f32,
    chrome_ready: bool,
    tab: Tab,
    manage_section: ManageSection,
    page_sig: (u8, u8, u8),
    page_at: Instant,
    show_logs: bool,
    show_import: bool,
    show_group: Option<String>,
    group_query: String,
    group_sort_delay: bool,
    profiles: Vec<Profile>,
    profiles_error: Option<String>,
    subscriptions: Vec<Subscription>,
    subs_error: Option<String>,
    subs_notice: Option<String>,
    sub_action_error: Option<String>,
    sub_action_notice: Option<String>,
    show_sub: Option<String>,
    show_sub_add: bool,
    sub_name: String,
    sub_url: String,
    sub_remove_confirm: bool,
    rulesets: Vec<RulesetInfo>,
    rulesets_error: Option<String>,
    rulesets_notice: Option<String>,
    show_rulesets: bool,
    show_apps: bool,
    show_app_select: bool,
    apps_installed: Option<Vec<InstalledApp>>,
    apps_installed_error: Option<String>,
    apps_saved: Option<AppFilter>,
    apps_mode: String,
    apps_selected: HashSet<String>,
    apps_query: String,
    apps_system_tab: bool,
    apps_reset_scroll: bool,
    apps_error: Option<String>,
    apps_error_sticky: bool,
    refresh_apps_next: bool,
    tailscale: Option<TailscaleStatus>,
    tailscale_error: Option<String>,
    tailscale_notice: Option<String>,
    show_tailscale: bool,
    show_tailscale_exit: Option<String>,
    show_tailscale_name: Option<String>,
    tailscale_name: String,
    tailscale_logout_confirm: Option<TailscaleConfirm>,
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
    search_index: HashMap<String, String>,
    delays: HashMap<String, Option<u64>>,
    delay_at: Option<Instant>,
    nodes_error: Option<String>,
    groups_expanded: bool,
    test_after_nodes: bool,
    refresh_manage_next: bool,
    select_prev: Option<(String, String)>,
    group_reset_scroll: bool,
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

        let (events_tx, events_rx) = mpsc::channel();
        let (ip_tx, ip_rx) = mpsc::channel();
        let mut app = Self {
            events_tx,
            events_rx,
            latest_status: Arc::new(Mutex::new(None)),
            bridge_tx: None,
            bridge_child: None,
            bridge_gen: 0,
            bridge_ready: false,
            bridge_started: Instant::now(),
            cmd_gen: 0,
            pending_gen: 0,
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
            toast: None,
            toast_at: Instant::now(),
            toast_seq: 0,
            status: None,
            core_mem: None,
            autostart: false,
            logs: String::new(),
            last_error: None,
            started: false,
            refresh_logs_next: true,
            refresh_profiles_next: false,
            theme,
            android_app,
            top_extra: 0.0,
            safe_bottom: 0.0,
            left_extra: 0.0,
            right_extra: 0.0,
            chrome_ready: false,
            tab: Tab::Dashboard,
            manage_section: ManageSection::Profiles,
            page_sig: (0, 0, 0),
            page_at: Instant::now(),
            show_logs: false,
            show_import: false,
            show_group: None,
            group_query: String::new(),
            group_sort_delay: false,
            profiles: Vec::new(),
            profiles_error: None,
            subscriptions: Vec::new(),
            subs_error: None,
            subs_notice: None,
            sub_action_error: None,
            sub_action_notice: None,
            show_sub: None,
            show_sub_add: false,
            sub_name: String::new(),
            sub_url: String::new(),
            sub_remove_confirm: false,
            rulesets: Vec::new(),
            rulesets_error: None,
            rulesets_notice: None,
            show_rulesets: false,
            show_apps: false,
            show_app_select: false,
            apps_installed: None,
            apps_installed_error: None,
            apps_saved: None,
            apps_mode: "off".to_owned(),
            apps_selected: HashSet::new(),
            apps_query: String::new(),
            apps_system_tab: false,
            apps_reset_scroll: false,
            apps_error: None,
            apps_error_sticky: false,
            refresh_apps_next: false,
            tailscale: None,
            tailscale_error: None,
            tailscale_notice: None,
            show_tailscale: false,
            show_tailscale_exit: None,
            show_tailscale_name: None,
            tailscale_name: String::new(),
            tailscale_logout_confirm: None,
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
            search_index: HashMap::new(),
            delays: HashMap::new(),
            delay_at: None,
            nodes_error: None,
            groups_expanded: false,
            test_after_nodes: false,
            refresh_manage_next: false,
            select_prev: None,
            group_reset_scroll: false,
            import_text: String::new(),
            import_error: None,
            notice: None,
            speeds: Speeds::default(),
        };
        app.chrome_ready = app.apply_chrome(&cc.egui_ctx);
        app.start_bridge(&cc.egui_ctx);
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
        let latest = self.latest_status.lock().unwrap().take();
        if let Some((generation, text)) = latest {
            if generation == self.bridge_gen {
                self.apply_status(ctx, &text);
            }
        }
        if !self.bridge_ready {
            let dead = self
                .bridge_child
                .as_mut()
                .map(|child| child.try_wait().ok().flatten().is_some())
                .unwrap_or(true);
            let timed_out = self.bridge_started.elapsed() > Duration::from_secs(15);
            if (dead || timed_out) && self.bridge_started.elapsed() >= Duration::from_secs(2) {
                self.start_bridge(ctx);
            }
        }
        if self.refresh_logs_next && self.bridge_ready && self.pending.is_none() {
            self.refresh_logs_next = false;
            self.refresh_logs(ctx);
        }
        if self.refresh_exports_next && self.bridge_ready && self.pending.is_none() {
            self.refresh_exports_next = false;
            if self.show_import {
                self.refresh_exports(ctx);
            }
        }
        if self.refresh_share_next && self.bridge_ready && self.pending.is_none() {
            self.refresh_share_next = false;
            if self.tab == Tab::Settings {
                self.refresh_share(ctx);
            }
        }
        if self.refresh_apps_next && self.bridge_ready && self.pending.is_none() {
            self.refresh_apps_next = false;
            if self.tab == Tab::Settings {
                self.refresh_apps(ctx);
            }
        }
        let mut handled = false;
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                BridgeEvent::Ready(generation) if generation == self.bridge_gen => {
                    self.bridge_ready = true;
                    self.request_status();
                    if self.tab == Tab::Dashboard {
                        self.refresh_ip(ctx);
                    }
                }
                BridgeEvent::Result { id, result }
                    if id == self.pending_gen && self.pending.is_some() =>
                {
                    self.quiet = false;
                    if let Some(pending) = self.pending.take() {
                        self.handle_result(ctx, pending, result);
                    }
                    handled = true;
                }
                BridgeEvent::Closed(generation) if generation == self.bridge_gen => {
                    self.bridge_ready = false;
                    self.bridge_tx = None;
                    self.pending = None;
                    self.queued_action = None;
                    self.tailscale = None;
                    self.tailscale_logout_confirm = None;
                    self.quiet = false;
                    self.last_error = Some("模块连接已断开，正在重连…".to_owned());
                }
                _ => {}
            }
        }
        if handled {
            if let Some(action) = self.queued_action.take() {
                self.do_action(ctx, action, false);
            }
            if self.refresh_manage_next
                && self.pending.is_none()
                && self.tab == Tab::Profiles
                && !self.show_import
                && self.show_group.is_none()
                && self.show_sub.is_none()
                && !self.show_sub_add
            {
                self.refresh_manage_next = false;
                self.refresh_manage_section(ctx);
            }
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

    fn apply_status(&mut self, ctx: &egui::Context, stdout: &str) {
        match parse_status(stdout) {
            Ok((envelope, extras)) => {
                if let Some(night) = extras.night {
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
                let old_revision = self
                    .status
                    .as_ref()
                    .map(|status| status.revision.clone())
                    .unwrap_or_default();
                let old_tags: Vec<String> = self
                    .tailscale
                    .as_ref()
                    .map(|tailscale| {
                        tailscale
                            .endpoints
                            .iter()
                            .map(|endpoint| endpoint.tag.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                self.autostart = extras.autostart;
                self.core_mem = extras.core_mem;
                // The section is only pushed while the core is connected.
                // Keep the last snapshot through a restart so an open exit
                // picker or logout confirmation is not treated as removed.
                if extras.tailscale.is_some() {
                    self.tailscale = extras.tailscale;
                }
                let new_revision = state
                    .as_ref()
                    .map(|status| status.revision.clone())
                    .unwrap_or_default();
                let new_tags: Vec<String> = self
                    .tailscale
                    .as_ref()
                    .map(|tailscale| {
                        tailscale
                            .endpoints
                            .iter()
                            .map(|endpoint| endpoint.tag.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                if old_revision != new_revision || old_tags != new_tags {
                    // The success notice belonged to the previous config set.
                    // Keep an action error: an enable failure can arrive just
                    // before the status push carrying the revision it applied.
                    self.tailscale_notice = None;
                }
                // A confirmation belongs to one exact card state: re-arm when
                // the endpoint switches state or gets a new login URL.
                let confirm_stale = self
                    .tailscale_logout_confirm
                    .as_ref()
                    .is_some_and(|confirm| {
                        !self.tailscale.as_ref().is_some_and(|tailscale| {
                            tailscale.endpoints.iter().any(|endpoint| {
                                endpoint.tag == confirm.tag
                                    && endpoint.state == confirm.state
                                    && endpoint.auth_url == confirm.auth_url
                            })
                        })
                    });
                if confirm_stale {
                    self.tailscale_logout_confirm = None;
                }
                let exit_missing = self
                    .show_tailscale_exit
                    .as_ref()
                    .is_some_and(|tag| !new_tags.contains(tag));
                if exit_missing {
                    self.show_tailscale_exit = None;
                }
                if self
                    .show_tailscale_name
                    .as_ref()
                    .is_some_and(|tag| !new_tags.contains(tag))
                {
                    self.show_tailscale_name = None;
                }
                self.speeds
                    .update(state.as_ref().and_then(|state| state.stats.as_ref()));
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
            }
            Err(err) => {
                // The previous tailnet snapshot no longer matches this feed.
                self.tailscale = None;
                self.tailscale_logout_confirm = None;
                self.last_error = Some(err);
            }
        }
    }

    fn handle_result(&mut self, ctx: &egui::Context, pending: Pending, result: CmdResult) {
        if !result.success && !pending.is_read() {
            self.haptic(Haptic::Reject);
        }
        match pending {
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
                            self.search_index = node_search_index(&self.nodes, &self.groups);
                            self.nodes_error = None;
                            self.delays.clear();
                            self.delay_at = None;
                            if let Some(tag) = &self.show_group {
                                if !self.groups.iter().any(|group| &group.tag == tag) {
                                    self.show_group = None;
                                }
                            }
                            if !self.nodes.is_empty() && self.test_after_nodes {
                                self.test_after_nodes = false;
                                self.spawn(ctx, Pending::Delay, bridge_args(&["delay"]));
                            } else {
                                self.test_after_nodes = false;
                            }
                        }
                        Err(err) => self.nodes_error = Some(err),
                    }
                } else {
                    self.test_after_nodes = false;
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
                        self.select_prev = None;
                        self.nodes_error = None;
                        self.refresh_ip(ctx);
                    } else {
                        self.revert_select();
                        self.nodes_error = Some("节点切换结果解析失败".to_owned());
                        self.show_toast("节点切换失败：结果无法解析");
                    }
                } else {
                    let text = select_error_text(&cli_error(&result));
                    self.revert_select();
                    self.nodes_error = Some(text.clone());
                    self.show_toast(text);
                }
            }
            Pending::Delay => {
                if result.success {
                    match parse_delays(&result.stdout) {
                        Ok(delays) => {
                            self.delays = delays;
                            self.delay_at = Some(Instant::now());
                            self.nodes_error = None;
                        }
                        Err(err) => self.nodes_error = Some(err),
                    }
                } else {
                    self.delays.clear();
                    self.delay_at = None;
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
                    self.sub_action_error = None;
                    self.sub_action_notice = Some("订阅已更新".to_owned());
                    self.notice = None;
                } else if let Some(failure) = failures.first() {
                    let text = subscription_error_text(&failure.error);
                    self.subs_error = Some(text.clone());
                    self.sub_action_error = Some(text);
                } else {
                    let text = subscription_error_text(&cli_error(&result));
                    self.subs_error = Some(text.clone());
                    self.sub_action_error = Some(text);
                }
                // An active subscription restarts the core on update.
                self.refresh_logs_next = true;
                self.refresh_ip(ctx);
                self.clear_nodes();
            }
            Pending::SubAdd => {
                if result.success {
                    self.subs_error = None;
                    self.sub_action_error = None;
                    self.subs_notice = Some("订阅已添加".to_owned());
                    self.show_sub_add = false;
                    self.manage_section = ManageSection::Subscriptions;
                    self.sub_name.clear();
                    self.sub_url.clear();
                    self.refresh_profiles_next = true;
                    self.refresh_subscriptions(ctx);
                } else {
                    let text = subscription_error_text(&cli_error(&result));
                    self.subs_error = Some(text.clone());
                    self.sub_action_error = Some(text);
                    self.refresh_profiles_next = true;
                    self.refresh_subscriptions(ctx);
                }
            }
            Pending::SubRemove => {
                if result.success {
                    self.subs_error = None;
                    self.sub_action_error = None;
                    self.sub_action_notice = None;
                    self.subs_notice = Some("订阅已删除".to_owned());
                    self.show_sub = None;
                    self.manage_section = ManageSection::Subscriptions;
                    self.refresh_profiles_next = true;
                    self.refresh_subscriptions(ctx);
                } else {
                    let text = subscription_error_text(&cli_error(&result));
                    self.subs_error = Some(text.clone());
                    self.sub_action_error = Some(text);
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
                    self.profiles_error = None;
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
                    let text = export_error_text(&cli_error(&result));
                    self.last_error = Some(text.clone());
                    self.profiles_error = Some(text);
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
                    self.refresh_share(ctx);
                } else {
                    let code = cli_error(&result);
                    self.share_error = Some(share_error_text(&code));
                    self.share_error_sticky = !share_error_transient(&code);
                    self.share_error_target = Some(enabled);
                    self.refresh_share(ctx);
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
                self.request_status();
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
            Pending::AppsStatus => {
                if result.success {
                    match parse_app_filter(&result.stdout) {
                        Ok(filter) => {
                            // A refresh must not wipe edits the user has not
                            // saved yet.
                            if !self.apps_dirty() {
                                self.apps_mode =
                                    if matches!(filter.mode.as_str(), "allow" | "exclude") {
                                        filter.mode.clone()
                                    } else {
                                        "off".to_owned()
                                    };
                                self.apps_selected = filter.packages.iter().cloned().collect();
                            }
                            self.apps_saved = Some(filter);
                            if !self.apps_error_sticky {
                                self.apps_error = None;
                            }
                        }
                        Err(err) => {
                            self.apps_error = Some(err);
                            self.apps_error_sticky = false;
                        }
                    }
                } else {
                    self.apps_error = Some(unknown_error_text(
                        &cli_error(&result),
                        "应用分流状态读取失败",
                    ));
                    self.apps_error_sticky = false;
                }
            }
            Pending::AppsSet => {
                if result.success {
                    match parse_app_filter(&result.stdout) {
                        Ok(filter) => {
                            self.apps_mode = filter.mode.clone();
                            self.apps_selected = filter.packages.iter().cloned().collect();
                            self.apps_saved = Some(filter);
                            self.apps_error = None;
                            self.apps_error_sticky = false;
                            self.show_toast("应用分流已保存");
                        }
                        Err(err) => {
                            self.apps_error = Some(err);
                            self.apps_error_sticky = true;
                        }
                    }
                    self.request_status();
                } else {
                    let code = cli_error(&result);
                    self.apps_error = Some(match code.as_str() {
                        "core_start_failed" | "startup_timeout" => {
                            "核心启动失败，已尝试恢复原设置".to_owned()
                        }
                        "apps_restore_failed" => {
                            "核心启动失败，原设置也未能恢复，请检查日志".to_owned()
                        }
                        _ => unknown_error_text(&code, "应用分流保存失败"),
                    });
                    self.apps_error_sticky = true;
                }
            }
            Pending::TailscaleExit => {
                let on_page = self.show_tailscale || self.show_tailscale_exit.is_some();
                if result.success {
                    self.tailscale_error = None;
                    let message = "出口节点已更新";
                    self.tailscale_notice = Some(message.to_owned());
                    if !on_page {
                        self.show_toast(message);
                    }
                } else {
                    let message = tailscale_error_text(&cli_error(&result));
                    self.tailscale_error = Some(message.clone());
                    self.tailscale_notice = None;
                    if !on_page {
                        self.show_toast(&message);
                    }
                }
                self.request_status();
                // The public IP follows the newly chosen exit node.
                self.refresh_ip(ctx);
            }
            Pending::TailscaleLogout => {
                let on_page = self.show_tailscale || self.show_tailscale_exit.is_some();
                self.tailscale_logout_confirm = None;
                if result.success {
                    self.tailscale_error = None;
                    let message = "已退出 Tailscale，请重新登录";
                    self.tailscale_notice = Some(message.to_owned());
                    if !on_page {
                        self.show_toast(message);
                    }
                } else {
                    let message = tailscale_error_text(&cli_error(&result));
                    self.tailscale_error = Some(message.clone());
                    self.tailscale_notice = None;
                    if !on_page {
                        self.show_toast(&message);
                    }
                }
                self.request_status();
                self.refresh_ip(ctx);
            }
            Pending::TailscaleEnable => {
                let on_page = self.show_tailscale || self.show_tailscale_exit.is_some();
                if result.success {
                    self.tailscale_error = None;
                    let already = serde_json::from_str::<serde_json::Value>(result.stdout.trim())
                        .ok()
                        .and_then(|value| value.get("enabled").and_then(|value| value.as_bool()))
                        == Some(false);
                    self.show_toast(if already {
                        "当前配置已有 Tailscale 端点"
                    } else {
                        "Tailscale 已启用，正在等待登录链接"
                    });
                } else {
                    let message = tailscale_error_text(&cli_error(&result));
                    self.tailscale_error = Some(message.clone());
                    if !on_page {
                        self.show_toast(&message);
                    }
                }
                self.request_status();
            }
            Pending::TailscaleName => {
                if result.success {
                    self.tailscale_error = None;
                    self.show_tailscale_name = None;
                    self.tailscale_name.clear();
                    self.tailscale_notice = Some("设备名称已保存".to_owned());
                } else {
                    self.tailscale_error = Some(tailscale_error_text(&cli_error(&result)));
                }
                self.request_status();
            }
            Pending::Start | Pending::Stop | Pending::Restart => {
                if result.success {
                    self.last_error = None;
                    self.refresh_logs_next = true;
                    self.refresh_ip(ctx);
                } else {
                    self.last_error = Some(control_error_text(&cli_error(&result)));
                }
                // Either way, re-read the real phase so the immediate
                // chip does not outlive a failed command.
                self.request_status();
            }
            Pending::Autostart(on) => {
                if result.success {
                    self.last_error = None;
                    self.refresh_logs_next = true;
                    self.request_status();
                } else {
                    self.autostart = !on;
                    self.last_error = Some(control_error_text(&cli_error(&result)));
                }
            }
        }
    }

    fn spawn(&mut self, ctx: &egui::Context, pending: Pending, args: Vec<String>) {
        let quiet = pending.is_read();
        self.spawn_with_input(ctx, pending, args, None, quiet);
    }

    fn spawn_with_input(
        &mut self,
        ctx: &egui::Context,
        pending: Pending,
        args: Vec<String>,
        input: Option<String>,
        quiet: bool,
    ) {
        if self.pending.is_some() {
            return;
        }
        if !self.bridge_ready {
            self.show_toast("正在连接模块…");
            return;
        }
        self.cmd_gen = self.cmd_gen.wrapping_add(1);
        self.pending_gen = self.cmd_gen;
        self.pending = Some(pending);
        self.quiet = quiet;
        let mut request = serde_json::json!({
            "id": self.pending_gen,
            "cmd": "run",
            "argv": args,
        });
        if let Some(input) = input {
            request["input"] = serde_json::Value::String(input);
        }
        if !self.send_bridge(request) {
            self.pending = None;
            self.quiet = false;
            self.show_toast("模块连接已断开");
            return;
        }
        ctx.request_repaint();
    }

    fn send_bridge(&mut self, value: serde_json::Value) -> bool {
        let Some(tx) = &self.bridge_tx else {
            return false;
        };
        tx.send(value.to_string()).is_ok()
    }

    fn request_status(&mut self) {
        if self.bridge_ready {
            let _ = self.send_bridge(serde_json::json!({ "cmd": "status" }));
        }
    }

    fn refresh_logs(&mut self, ctx: &egui::Context) {
        if self.pending.is_some() || !self.bridge_ready {
            return;
        }
        self.cmd_gen = self.cmd_gen.wrapping_add(1);
        self.pending_gen = self.cmd_gen;
        self.pending = Some(Pending::Logs);
        self.quiet = true;
        let request = serde_json::json!({
            "id": self.pending_gen,
            "cmd": "logs",
            "lines": 300,
        });
        if !self.send_bridge(request) {
            self.pending = None;
            self.quiet = false;
            return;
        }
        ctx.request_repaint();
    }

    fn start_bridge(&mut self, ctx: &egui::Context) {
        self.stop_bridge();
        self.bridge_gen = self.bridge_gen.wrapping_add(1);
        let generation = self.bridge_gen;
        let su = if std::path::Path::new("/system/bin/su").exists() {
            "/system/bin/su"
        } else {
            "su"
        };
        let mut command = Command::new(su);
        command
            .arg("-c")
            .arg(format!("{SB4A} bridge"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                self.last_error = Some(format!("无法连接模块：{err}"));
                self.bridge_started = Instant::now();
                return;
            }
        };
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        self.bridge_child = Some(child);
        let (write_tx, write_rx) = mpsc::channel::<String>();
        self.bridge_tx = Some(write_tx);
        if let Some(mut stdin) = stdin {
            std::thread::spawn(move || {
                for line in write_rx {
                    if stdin.write_all(line.as_bytes()).is_err()
                        || stdin.write_all(b"\n").is_err()
                        || stdin.flush().is_err()
                    {
                        break;
                    }
                }
            });
        }
        if let Some(stdout) = stdout {
            let events = self.events_tx.clone();
            let ip = self.ip_tx.clone();
            let latest_status = self.latest_status.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                        continue;
                    };
                    match value.get("event").and_then(|value| value.as_str()) {
                        Some("ready") => {
                            let _ = events.send(BridgeEvent::Ready(generation));
                        }
                        Some("status") => {
                            let text = value
                                .get("text")
                                .and_then(|value| value.as_str())
                                .unwrap_or("")
                                .to_owned();
                            *latest_status.lock().unwrap() = Some((generation, text));
                        }
                        _ => {
                            if let Some(id) = value.get("id").and_then(|value| value.as_u64()) {
                                let result = CmdResult {
                                    stdout: value
                                        .get("stdout")
                                        .and_then(|value| value.as_str())
                                        .unwrap_or("")
                                        .to_owned(),
                                    stderr: value
                                        .get("stderr")
                                        .and_then(|value| value.as_str())
                                        .unwrap_or("")
                                        .to_owned(),
                                    success: value
                                        .get("ok")
                                        .and_then(|value| value.as_bool())
                                        .unwrap_or(false),
                                };
                                if id >= IP_ID_BASE {
                                    let _ = ip.send((id - IP_ID_BASE, result));
                                } else {
                                    let _ = events.send(BridgeEvent::Result { id, result });
                                }
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                let _ = events.send(BridgeEvent::Closed(generation));
                ctx.request_repaint();
            });
        }
        self.bridge_ready = false;
        self.bridge_started = Instant::now();
    }

    fn stop_bridge(&mut self) {
        self.bridge_tx = None;
        if let Some(mut child) = self.bridge_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.bridge_ready = false;
    }

    fn refresh_profiles(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Profiles, bridge_args(&["config", "list"]));
    }

    fn refresh_nodes(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Nodes, bridge_args(&["nodes"]));
    }

    fn refresh_subscriptions(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Subscriptions, bridge_args(&["sub", "list"]));
    }

    fn refresh_rulesets(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Rulesets, bridge_args(&["ruleset", "status"]));
    }

    fn refresh_exports(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::Exports, bridge_args(&["config", "exports"]));
    }

    fn refresh_share(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::ShareStatus, bridge_args(&["share", "status"]));
    }

    fn refresh_apps(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, Pending::AppsStatus, bridge_args(&["apps", "status"]));
    }

    fn apps_dirty(&self) -> bool {
        self.apps_saved.as_ref().is_some_and(|saved| {
            saved.mode != self.apps_mode
                || saved.packages.len() != self.apps_selected.len()
                || saved
                    .packages
                    .iter()
                    .any(|package| !self.apps_selected.contains(package))
        })
    }

    fn reload_installed_apps(&mut self) {
        match installed_apps(&self.android_app) {
            Ok(apps) => {
                self.apps_installed = Some(apps);
                self.apps_installed_error = None;
            }
            Err(err) => {
                if self.apps_installed.is_none() {
                    self.apps_installed = Some(Vec::new());
                }
                self.apps_installed_error = Some(err);
            }
        }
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
        self.manage_section = ManageSection::Profiles;
        self.refresh_logs_next = true;
        self.refresh_profiles(ctx);
        self.refresh_ip(ctx);
        self.clear_nodes();
    }

    fn clear_subs(&mut self) {
        self.show_sub = None;
        self.show_sub_add = false;
        self.subs_error = None;
        self.subs_notice = None;
        self.sub_action_error = None;
        self.sub_action_notice = None;
        self.sub_name.clear();
        self.sub_url.clear();
    }

    fn clear_nodes(&mut self) {
        self.show_group = None;
        self.groups_expanded = false;
        self.test_after_nodes = false;
        self.select_prev = None;
        self.nodes.clear();
        self.groups.clear();
        self.search_index.clear();
        self.delays.clear();
        self.delay_at = None;
        self.nodes_error = None;
    }

    fn show_toast(&mut self, text: impl Into<String>) {
        self.toast = Some(text.into());
        self.toast_at = Instant::now();
        self.toast_seq = self.toast_seq.wrapping_add(1);
    }

    fn haptic(&self, kind: Haptic) {
        let sdk = AndroidApp::sdk_version();
        let constant = match kind {
            Haptic::Click => 6, // CONTEXT_CLICK
            Haptic::Confirm if sdk >= 30 => 16,
            Haptic::Confirm => 6,
            Haptic::Reject if sdk >= 30 => 17,
            Haptic::Reject => 0, // LONG_PRESS
        };
        let Ok(vm) = (unsafe { jni::JavaVM::from_raw(self.android_app.vm_as_ptr().cast()) }) else {
            return;
        };
        let Ok(mut env) = vm.attach_current_thread() else {
            return;
        };
        let activity =
            unsafe { jni::objects::JObject::from_raw(self.android_app.activity_as_ptr().cast()) };
        let _ = env.call_method(
            &activity,
            "performHapticFeedback",
            "(I)Z",
            &[jni::objects::JValue::Int(constant)],
        );
        let _ = env.exception_clear();
        std::mem::forget(activity);
    }

    /// Hand the one-time Tailscale login URL to the browser. The URL is a
    /// credential: it is never logged or shown as text.
    fn open_login_url(&self, url: &str) -> bool {
        if !(url.starts_with("https://") || url.starts_with("http://")) || url.len() > 4096 {
            return false;
        }
        let Ok(vm) = (unsafe { jni::JavaVM::from_raw(self.android_app.vm_as_ptr().cast()) }) else {
            return false;
        };
        let Ok(mut env) = vm.attach_current_thread() else {
            return false;
        };
        let activity =
            unsafe { jni::objects::JObject::from_raw(self.android_app.activity_as_ptr().cast()) };
        // Everything created here is a local ref; pop the frame explicitly
        // so the long-lived app thread never accumulates them.
        let result = env.with_local_frame(8, |env| -> jni::errors::Result<()> {
            let text = env.new_string(url)?;
            let uri_class = env.find_class("android/net/Uri")?;
            let uri = env
                .call_static_method(
                    uri_class,
                    "parse",
                    "(Ljava/lang/String;)Landroid/net/Uri;",
                    &[jni::objects::JValue::Object(&text)],
                )?
                .l()?;
            let intent_class = env.find_class("android/content/Intent")?;
            let action = env.new_string("android.intent.action.VIEW")?;
            let intent = env.new_object(
                intent_class,
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[
                    jni::objects::JValue::Object(&action),
                    jni::objects::JValue::Object(&uri),
                ],
            )?;
            env.call_method(
                &activity,
                "startActivity",
                "(Landroid/content/Intent;)V",
                &[jni::objects::JValue::Object(&intent)],
            )?;
            Ok(())
        });
        let opened = result.is_ok();
        if let Err(err) = result {
            log::warn!("failed to open login url: {err}");
            let _ = env.exception_clear();
        }
        std::mem::forget(activity);
        opened
    }

    fn revert_select(&mut self) {
        if let Some((tag, now)) = self.select_prev.take() {
            if let Some(group) = self.groups.iter_mut().find(|group| group.tag == tag) {
                group.now = now;
            }
        }
    }

    /// Move the pill immediately. Only one action can be queued, so a newer
    /// pick drops an older optimistic move instead of leaving it unapplied.
    fn stage_select(&mut self, group: &str, tag: &str) {
        if self
            .select_prev
            .as_ref()
            .is_some_and(|(prev, _)| prev != group)
        {
            self.revert_select();
        }
        if self.select_prev.is_none() {
            self.select_prev = self
                .groups
                .iter()
                .find(|item| item.tag == group)
                .map(|item| (item.tag.clone(), item.now.clone()));
        }
        if let Some(item) = self.groups.iter_mut().find(|item| item.tag == group) {
            item.now = tag.to_owned();
        }
    }

    /// The exit IP lives outside the serialized command slot: the lookup can
    /// take seconds and must never block start/stop. Each request carries a
    /// sequence number so an older answer cannot overwrite a newer one.
    fn refresh_ip(&mut self, ctx: &egui::Context) {
        if !self.bridge_ready {
            return;
        }
        self.ip_seq += 1;
        self.ip_pending = true;
        self.ip_failed = false;
        self.last_ip_refresh = Instant::now();
        let request = serde_json::json!({
            "id": IP_ID_BASE + self.ip_seq,
            "cmd": "run",
            "argv": ["ip"],
        });
        if !self.send_bridge(request) {
            self.ip_pending = false;
        }
        ctx.request_repaint();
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
            || self.show_apps
            || self.show_import
            || self.show_group.is_some()
            || self.show_sub.is_some()
            || self.show_sub_add
            || self.show_tailscale
            || self.show_tailscale_exit.is_some()
            || self.show_tailscale_name.is_some()
    }

    fn refresh_manage_section(&mut self, ctx: &egui::Context) {
        match self.manage_section {
            ManageSection::Profiles => self.refresh_profiles(ctx),
            ManageSection::Subscriptions => self.refresh_subscriptions(ctx),
            ManageSection::Nodes => self.refresh_nodes(ctx),
        }
    }

    fn do_action(&mut self, ctx: &egui::Context, action: UiAction, haptic: bool) {
        // A committed action means typing is done; drop the IME so it cannot
        // cover the result.
        ctx.memory_mut(|mem| mem.stop_text_input());
        if haptic {
            let confirm = matches!(
                &action,
                UiAction::Start
                    | UiAction::Stop
                    | UiAction::Restart
                    | UiAction::Autostart(_)
                    | UiAction::SelectNode { .. }
                    | UiAction::UseProfile(_)
                    | UiAction::AddSub
                    | UiAction::UpdateSub(_)
                    | UiAction::RemoveSub(_)
                    | UiAction::ImportConfig
                    | UiAction::ImportFile(_)
                    | UiAction::SetShare(_)
                    | UiAction::SaveApps
                    | UiAction::SetTailscaleExit { .. }
                    | UiAction::TailscaleLogout(_)
            );
            self.haptic(if confirm {
                Haptic::Confirm
            } else {
                Haptic::Click
            });
        }
        // A background read must never make a tap wait. Abandon it and let
        // the action take the pipe; the read's late result is dropped by the
        // command generation. UI-only actions can run alongside the read.
        if self.quiet && self.pending.is_some() && !action.is_local() {
            self.pending = None;
            self.quiet = false;
        }
        // A latency batch can take a while. Keep navigation live, but hold
        // state-changing actions until it returns so the single CLI pipe is
        // never silently dropped.
        if self.pending == Some(Pending::Delay)
            && !matches!(
                &action,
                UiAction::Tab(_)
                    | UiAction::Section(_)
                    | UiAction::Back
                    | UiAction::ToggleGroups
                    | UiAction::OpenGroup(_)
                    | UiAction::OpenSubDetail(_)
                    | UiAction::OpenSubAdd
                    | UiAction::OpenImport
                    | UiAction::OpenLogs
                    | UiAction::OpenRulesets
                    | UiAction::OpenApps
                    | UiAction::OpenAppSelect
                    | UiAction::SetAppsMode(_)
                    | UiAction::ToggleApp(_)
                    | UiAction::SelectDomesticApps
                    | UiAction::ClearAppSelection
                    | UiAction::ReadClipboard
                    | UiAction::ReadSubClipboard
                    | UiAction::ConfirmRemoveSub
                    | UiAction::OpenTailscale
                    | UiAction::OpenTailscaleExit(_)
                    | UiAction::ArmTailscaleLogout(_)
                    | UiAction::OpenTailscaleLogin(_)
            )
        {
            if let UiAction::SelectNode { group, tag } = &action {
                self.stage_select(group, tag);
                self.show_toast(format!("已排队：{}", display_tag(tag)));
            } else {
                // The previous queued action will never run; undo its
                // optimistic move.
                self.revert_select();
                self.show_toast("测速进行中，操作已排队");
            }
            self.queued_action = Some(action);
            return;
        }
        match action {
            UiAction::RefreshLogs => self.refresh_logs(ctx),
            UiAction::Start => self.spawn(ctx, Pending::Start, bridge_args(&["start"])),
            UiAction::Stop => self.spawn(ctx, Pending::Stop, bridge_args(&["stop"])),
            UiAction::Restart => self.spawn(ctx, Pending::Restart, bridge_args(&["restart"])),
            UiAction::Autostart(on) => {
                self.autostart = on;
                self.spawn(
                    ctx,
                    Pending::Autostart(on),
                    bridge_args(&["autostart", if on { "on" } else { "off" }]),
                );
            }
            UiAction::Tab(tab) => {
                if self.tab == tab {
                    match tab {
                        Tab::Settings => {
                            self.show_logs = false;
                            self.show_rulesets = false;
                            self.show_apps = false;
                            self.show_tailscale = false;
                            self.show_tailscale_exit = None;
                            self.show_tailscale_name = None;
                            self.tailscale_error = None;
                            self.tailscale_notice = None;
                            self.tailscale_logout_confirm = None;
                            self.clear_share_error();
                            self.share_notice = None;
                            self.refresh_share_next = true;
                            self.refresh_apps_next = true;
                        }
                        Tab::Profiles => {
                            self.show_group = None;
                            self.clear_import();
                            self.clear_subs();
                            self.notice = None;
                            if self.pending.is_none() {
                                self.refresh_manage_next = false;
                                self.refresh_manage_section(ctx);
                            } else {
                                self.refresh_manage_next = true;
                            }
                        }
                        Tab::Dashboard => {}
                    }
                    return;
                }
                self.tab = tab;
                self.show_logs = false;
                self.show_rulesets = false;
                self.show_apps = false;
                self.show_tailscale = false;
                self.show_tailscale_exit = None;
                self.show_tailscale_name = None;
                self.tailscale_logout_confirm = None;
                self.show_group = None;
                self.clear_import();
                self.clear_subs();
                self.notice = None;
                if tab == Tab::Settings {
                    self.clear_share_error();
                    self.share_notice = None;
                    self.refresh_share_next = true;
                    self.refresh_apps_next = true;
                }
                if tab == Tab::Profiles {
                    self.profiles_error = None;
                    if self.pending.is_none() {
                        self.refresh_manage_next = false;
                        self.refresh_manage_section(ctx);
                    } else {
                        self.refresh_manage_next = true;
                    }
                }
            }
            UiAction::Section(section) => {
                self.tab = Tab::Profiles;
                self.show_logs = false;
                self.show_rulesets = false;
                self.show_apps = false;
                self.show_group = None;
                self.clear_import();
                self.clear_subs();
                self.notice = None;
                self.sub_remove_confirm = false;
                if self.manage_section == section {
                    if self.pending.is_none() {
                        self.refresh_manage_next = false;
                        self.refresh_manage_section(ctx);
                    } else {
                        self.refresh_manage_next = true;
                    }
                    return;
                }
                self.manage_section = section;
                if self.pending.is_none() {
                    self.refresh_manage_next = false;
                    self.refresh_manage_section(ctx);
                } else {
                    self.refresh_manage_next = true;
                }
            }
            UiAction::OpenLogs => {
                self.tab = Tab::Settings;
                self.show_logs = true;
                self.show_rulesets = false;
                self.show_apps = false;
                self.show_tailscale = false;
                self.show_tailscale_exit = None;
                self.show_tailscale_name = None;
                self.show_group = None;
                self.clear_import();
                self.clear_subs();
                self.notice = None;
                if self.pending.is_none() {
                    self.refresh_logs(ctx);
                }
            }
            UiAction::OpenGroup(tag) => {
                self.manage_section = ManageSection::Nodes;
                self.show_group = Some(tag);
                self.group_query.clear();
                self.group_reset_scroll = true;
                self.nodes_error = None;
            }
            UiAction::ToggleGroups => {
                self.groups_expanded = !self.groups_expanded;
            }
            UiAction::OpenSubDetail(name) => {
                self.manage_section = ManageSection::Subscriptions;
                self.show_sub = Some(name);
                self.show_sub_add = false;
                self.sub_remove_confirm = false;
                self.subs_error = None;
                self.sub_action_error = None;
                self.sub_action_notice = None;
            }
            UiAction::OpenSubAdd => {
                self.show_sub_add = true;
                self.show_sub = None;
                self.manage_section = ManageSection::Subscriptions;
                self.sub_name.clear();
                self.sub_url.clear();
                self.subs_error = None;
                self.sub_action_error = None;
                self.sub_action_notice = None;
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
                        let input = serde_json::json!({ "name": name, "url": url }).to_string();
                        self.spawn_with_input(
                            ctx,
                            Pending::SubAdd,
                            bridge_args(&["sub", "add"]),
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
                    self.sub_action_error = None;
                    self.sub_action_notice = None;
                    self.spawn(
                        ctx,
                        Pending::SubUpdate,
                        bridge_args(&["sub", "update", &name]),
                    );
                }
            }
            UiAction::UpdateAllSubs => {
                if self.pending.is_none() {
                    self.subs_error = None;
                    self.subs_notice = None;
                    self.sub_action_error = None;
                    self.sub_action_notice = None;
                    self.spawn(ctx, Pending::SubUpdateAll, bridge_args(&["sub", "update"]));
                }
            }
            UiAction::ConfirmRemoveSub => {
                self.sub_remove_confirm = true;
            }
            UiAction::RemoveSub(name) => {
                if self.pending.is_none() {
                    self.subs_error = None;
                    self.sub_action_error = None;
                    self.spawn(
                        ctx,
                        Pending::SubRemove,
                        bridge_args(&["sub", "remove", &name]),
                    );
                }
            }
            UiAction::SelectNode { group, tag } => {
                if self.pending.is_none() && !group.is_empty() && !tag.is_empty() {
                    self.nodes_error = None;
                    self.stage_select(&group, &tag);
                    self.spawn_with_input(
                        ctx,
                        Pending::Select,
                        bridge_args(&["node", "select", group.as_str(), tag.as_str()]),
                        None,
                        false,
                    );
                }
            }
            UiAction::RefreshNodes => {
                if self.pending.is_none() {
                    self.nodes_error = None;
                    self.test_after_nodes = true;
                    self.refresh_nodes(ctx);
                }
            }
            UiAction::TestNodes => {
                if self.pending.is_none() && !self.nodes.is_empty() {
                    self.delays.clear();
                    self.delay_at = None;
                    self.nodes_error = None;
                    self.spawn(ctx, Pending::Delay, bridge_args(&["delay"]));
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
                        bridge_args(&["config", "use", &revision]),
                    );
                }
            }
            UiAction::OpenImport => {
                self.tab = Tab::Profiles;
                self.manage_section = ManageSection::Profiles;
                self.show_logs = false;
                self.show_rulesets = false;
                self.show_apps = false;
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
                    let input = serde_json::json!({ "name": name }).to_string();
                    self.spawn_with_input(
                        ctx,
                        Pending::ImportFile,
                        bridge_args(&["config", "import", "--file"]),
                        Some(input),
                        false,
                    );
                }
            }
            UiAction::ExportConfig => {
                if self.pending.is_none() {
                    self.notice = None;
                    self.spawn(
                        ctx,
                        Pending::Export,
                        bridge_args(&["config", "export", "--save"]),
                    );
                }
            }
            UiAction::SetShare(enabled) => {
                if self.pending.is_none() {
                    self.clear_share_error();
                    self.share_notice = None;
                    self.spawn(
                        ctx,
                        Pending::Share(enabled),
                        bridge_args(&["share", if enabled { "on" } else { "off" }]),
                    );
                }
            }
            UiAction::RefreshShareRouting => {
                if self.pending.is_none() {
                    self.clear_share_error();
                    self.share_notice = None;
                    self.spawn(
                        ctx,
                        Pending::ShareRefresh,
                        bridge_args(&["share", "refresh"]),
                    );
                }
            }
            UiAction::ImportConfig => {
                if self.pending.is_none() && !self.import_text.is_empty() {
                    self.import_error = None;
                    self.notice = None;
                    let input = self.import_text.clone();
                    self.spawn_with_input(
                        ctx,
                        Pending::Import,
                        bridge_args(&["config", "import"]),
                        Some(input),
                        false,
                    );
                }
            }
            UiAction::OpenRulesets => {
                self.tab = Tab::Settings;
                self.show_logs = false;
                self.show_rulesets = true;
                self.show_apps = false;
                self.show_tailscale = false;
                self.show_tailscale_exit = None;
                self.show_tailscale_name = None;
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
                    self.spawn(ctx, Pending::Ruleset, bridge_args(&["ruleset", "update"]));
                }
            }
            UiAction::OpenApps => {
                self.tab = Tab::Settings;
                self.show_logs = false;
                self.show_rulesets = false;
                self.show_apps = true;
                self.show_app_select = false;
                self.show_tailscale = false;
                self.show_tailscale_exit = None;
                self.show_tailscale_name = None;
                // Keep a failed save visible until the next save; the root
                // Settings page shows apps_error as a banner.
                self.apps_query.clear();
                self.apps_system_tab = false;
                self.apps_reset_scroll = true;
                self.reload_installed_apps();
                if self.pending.is_none() {
                    self.refresh_apps(ctx);
                } else {
                    self.refresh_apps_next = true;
                }
            }
            UiAction::RefreshApps => {
                if self.pending.is_none() {
                    self.apps_error = None;
                    self.apps_error_sticky = false;
                    self.reload_installed_apps();
                    self.refresh_apps(ctx);
                }
            }
            UiAction::OpenAppSelect => {
                if self.apps_mode != "off" {
                    self.show_app_select = true;
                    self.apps_query.clear();
                    self.apps_system_tab = false;
                    self.apps_reset_scroll = true;
                }
            }
            UiAction::SetAppsMode(mode) => {
                self.apps_mode = mode;
                self.apps_error = None;
                self.apps_error_sticky = false;
            }
            UiAction::ToggleApp(package) => {
                if !self.apps_selected.remove(&package) {
                    if self.apps_selected.len() >= 512 {
                        self.show_toast("最多选择 512 个应用");
                        return;
                    }
                    self.apps_selected.insert(package);
                }
                self.apps_error = None;
                self.apps_error_sticky = false;
            }
            UiAction::SelectDomesticApps => {
                let mut packages: Vec<String> = self
                    .apps_installed
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .filter(|app| is_domestic_app(app))
                    .map(|app| app.package.clone())
                    .collect();
                packages.sort();
                packages.dedup();
                if packages.is_empty() {
                    self.show_toast("没有找到国内应用");
                    return;
                }
                let added = packages
                    .iter()
                    .filter(|package| !self.apps_selected.contains(*package))
                    .count();
                if added == 0 {
                    self.show_toast("国内应用都已勾选");
                    return;
                }
                if self.apps_selected.len() + added > 512 {
                    self.show_toast("超过 512 个应用上限，请手动选择");
                    return;
                }
                self.apps_selected.extend(packages);
                self.apps_error = None;
                self.apps_error_sticky = false;
                self.show_toast(format!("已勾选 {added} 个国内应用"));
            }
            UiAction::ClearAppSelection => {
                self.apps_selected.clear();
                self.apps_error = None;
                self.apps_error_sticky = false;
                self.show_toast("已清空所选");
            }
            UiAction::SaveApps => {
                if self.pending.is_none() {
                    let mut packages: Vec<String> = self.apps_selected.iter().cloned().collect();
                    packages.sort();
                    let input = serde_json::json!({ "mode": self.apps_mode, "packages": packages })
                        .to_string();
                    self.apps_error = None;
                    self.apps_error_sticky = false;
                    self.spawn_with_input(
                        ctx,
                        Pending::AppsSet,
                        bridge_args(&["apps", "set"]),
                        Some(input),
                        false,
                    );
                }
            }
            UiAction::OpenTailscale => {
                self.tab = Tab::Settings;
                self.show_logs = false;
                self.show_rulesets = false;
                self.show_apps = false;
                self.show_tailscale = true;
                self.show_tailscale_exit = None;
                self.show_tailscale_name = None;
                self.tailscale_error = None;
                self.tailscale_notice = None;
                self.tailscale_logout_confirm = None;
                self.notice = None;
                self.request_status();
            }
            UiAction::OpenTailscaleExit(endpoint) => {
                if self
                    .tailscale
                    .as_ref()
                    .is_some_and(|status| status.endpoints.iter().any(|item| item.tag == endpoint))
                {
                    self.show_tailscale_exit = Some(endpoint);
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    self.tailscale_logout_confirm = None;
                }
            }
            UiAction::OpenTailscaleName(endpoint) => {
                if let Some(item) = self
                    .tailscale
                    .as_ref()
                    .and_then(|status| status.endpoints.iter().find(|item| item.tag == endpoint))
                {
                    self.tailscale_name = if item.hostname.is_empty() {
                        TAILSCALE_DEFAULT_HOSTNAME.to_owned()
                    } else {
                        item.hostname.clone()
                    };
                    self.show_tailscale_name = Some(endpoint);
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    self.tailscale_logout_confirm = None;
                }
            }
            UiAction::SetTailscaleName(name) => {
                if self.pending.is_none()
                    && !name.is_empty()
                    && let Some(endpoint) = self.show_tailscale_name.clone()
                {
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    self.spawn(
                        ctx,
                        Pending::TailscaleName,
                        bridge_args(&["tailscale", "hostname", endpoint.as_str(), name.as_str()]),
                    );
                }
            }
            UiAction::SetTailscaleExit {
                endpoint,
                stable_id,
            } => {
                if self.pending.is_none() && !endpoint.is_empty() {
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    let stable = if stable_id.is_empty() {
                        "-"
                    } else {
                        stable_id.as_str()
                    };
                    self.spawn(
                        ctx,
                        Pending::TailscaleExit,
                        bridge_args(&["tailscale", "exit-node", endpoint.as_str(), stable]),
                    );
                }
            }
            UiAction::EnableTailscale => {
                if self.pending.is_none() {
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    self.spawn(
                        ctx,
                        Pending::TailscaleEnable,
                        bridge_args(&["tailscale", "enable"]),
                    );
                }
            }
            UiAction::ArmTailscaleLogout(endpoint) => {
                self.tailscale_logout_confirm = self
                    .tailscale
                    .as_ref()
                    .and_then(|status| status.endpoints.iter().find(|item| item.tag == endpoint))
                    .map(|item| TailscaleConfirm {
                        tag: item.tag.clone(),
                        state: item.state.clone(),
                        auth_url: item.auth_url.clone(),
                    });
            }
            UiAction::TailscaleLogout(endpoint) => {
                if self.pending.is_none() && !endpoint.is_empty() {
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    self.spawn(
                        ctx,
                        Pending::TailscaleLogout,
                        bridge_args(&["tailscale", "logout", endpoint.as_str()]),
                    );
                }
            }
            UiAction::OpenTailscaleLogin(endpoint) => {
                self.tailscale_error = None;
                self.tailscale_notice = None;
                self.tailscale_logout_confirm = None;
                let url = self
                    .tailscale
                    .as_ref()
                    .and_then(|status| {
                        status
                            .endpoints
                            .iter()
                            .find(|item| item.tag == endpoint)
                            .map(|item| item.auth_url.clone())
                    })
                    .unwrap_or_default();
                if url.is_empty() {
                    self.show_toast("登录链接还没有生成");
                } else if !self.open_login_url(&url) {
                    self.show_toast("无法打开登录链接");
                }
            }
            UiAction::Back => {
                if self.show_tailscale_name.is_some() {
                    self.show_tailscale_name = None;
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    self.tailscale_logout_confirm = None;
                } else if self.show_tailscale_exit.is_some() {
                    self.show_tailscale_exit = None;
                    self.show_tailscale_name = None;
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    self.tailscale_logout_confirm = None;
                } else if self.show_tailscale {
                    self.show_tailscale = false;
                    self.tailscale_error = None;
                    self.tailscale_notice = None;
                    self.tailscale_logout_confirm = None;
                } else if self.show_sub_add {
                    self.show_sub_add = false;
                    self.subs_error = None;
                    self.sub_action_error = None;
                    self.sub_action_notice = None;
                } else if self.show_sub.is_some() {
                    self.show_sub = None;
                    self.sub_remove_confirm = false;
                    self.subs_error = None;
                    self.sub_action_error = None;
                    self.sub_action_notice = None;
                } else if self.show_group.is_some() {
                    self.show_group = None;
                } else if self.show_import {
                    self.clear_import();
                } else if self.show_apps && self.show_app_select {
                    self.show_app_select = false;
                } else if self.show_apps {
                    if self.apps_dirty() {
                        self.show_toast("有未保存的更改，点保存后才会生效");
                    }
                    self.show_apps = false;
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
            } else if ui.ctx().text_edit_focused() {
                // First back closes the keyboard instead of leaving the page.
                ui.ctx().memory_mut(|mem| mem.stop_text_input());
            } else if self.sub_page_open() {
                self.do_action(ui.ctx(), UiAction::Back, false);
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
            self.request_status();
            self.refresh_ip(ui.ctx());
        }
        if self.bridge_ready
            && self.tab == Tab::Settings
            && self.pending.is_none()
            && self.last_share_refresh.elapsed() >= SHARE_REFRESH_EVERY
        {
            self.refresh_share(ui.ctx());
        }
        if self.bridge_ready
            && !self.ip_pending
            && self.last_ip_refresh.elapsed() >= IP_REFRESH_EVERY
        {
            self.refresh_ip(ui.ctx());
        }
        if self.pending.is_some() && !self.quiet {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }

        let p = Palette::for_theme(ui.ctx().theme());
        let busy_flag = self.pending.is_some() && !self.quiet;
        // Show the chip/subline for the command that is running, not the last
        // polled phase.
        let phase_override = match self.pending {
            Some(Pending::Start | Pending::Restart) => Some("starting"),
            Some(Pending::Stop) => Some("stopping"),
            _ => None,
        };
        let status = self.status.clone();
        let core_mem = self.core_mem;
        let speeds = self.speeds.clone();
        let error = self.last_error.clone();
        let logs = self.logs.clone();
        let autostart = self.autostart;
        let tab = self.tab;
        let manage_section = self.manage_section;
        let show_logs = self.show_logs;
        let show_rulesets = self.show_rulesets;
        let show_apps = self.show_apps;
        let show_app_select = show_apps && self.show_app_select;
        let show_import = self.show_import;
        let apps_installed = std::mem::take(&mut self.apps_installed);
        let apps_installed_error = self.apps_installed_error.clone();
        let apps_saved = self.apps_saved.clone();
        let apps_loading = self.refresh_apps_next || self.pending == Some(Pending::AppsStatus);
        let apps_saving = self.pending == Some(Pending::AppsSet);
        let apps_error = self.apps_error.clone();
        let apps_mode = self.apps_mode.clone();
        let mut apps_selected = std::mem::take(&mut self.apps_selected);
        let mut apps_query = self.apps_query.clone();
        let mut apps_system_tab = self.apps_system_tab;
        let mut apps_reset_scroll = self.apps_reset_scroll;
        let profiles = self.profiles.clone();
        let profiles_error = self.profiles_error.clone();
        // A section chosen while a command runs has a refresh queued; show
        // its empty state as loading until that refresh lands.
        let deferred_section = self.refresh_manage_next.then_some(self.manage_section);
        let loading_profiles = self.pending == Some(Pending::Profiles)
            || deferred_section == Some(ManageSection::Profiles);
        let nodes = self.nodes.clone();
        let groups = self.groups.clone();
        // Moved out for the frame instead of cloned; the page draws with it by
        // reference and it goes back before any action runs.
        let search_index = std::mem::take(&mut self.search_index);
        let delays = self.delays.clone();
        let delay_at = self.delay_at;
        let nodes_error = self.nodes_error.clone();
        let groups_expanded = self.groups_expanded;
        let loading_nodes =
            self.pending == Some(Pending::Nodes) || deferred_section == Some(ManageSection::Nodes);
        let testing_nodes = self.pending == Some(Pending::Delay);
        let controls_enabled = !busy_flag || testing_nodes;
        let apps_clear_enabled = show_app_select
            && show_apps
            && !apps_selected.is_empty()
            && controls_enabled
            && !apps_saving
            && apps_saved.is_some();
        let show_group = self.show_group.clone();
        let share = self.share.clone();
        let share_error = self.share_error.clone();
        let share_notice = self.share_notice.clone();
        let loading_share = self.refresh_share_next || self.pending == Some(Pending::ShareStatus);
        let toggling_share = matches!(self.pending, Some(Pending::Share(_)));
        let refreshing_share = self.pending == Some(Pending::ShareRefresh);
        let rulesets = self.rulesets.clone();
        let rulesets_error = self.rulesets_error.clone();
        let rulesets_notice = self.rulesets_notice.clone();
        let loading_rulesets = self.pending == Some(Pending::Rulesets);
        let tailscale = if tab == Tab::Settings {
            self.tailscale.clone()
        } else {
            None
        };
        let tailscale_error = self.tailscale_error.clone();
        let tailscale_notice = self.tailscale_notice.clone();
        let show_tailscale = self.show_tailscale;
        let show_tailscale_exit = self.show_tailscale_exit.clone();
        let show_tailscale_name = self.show_tailscale_name.clone();
        let mut tailscale_name = self.tailscale_name.clone();
        let tailscale_logout_confirm = self.tailscale_logout_confirm.clone();
        let tailscale_busy = matches!(
            self.pending,
            Some(Pending::TailscaleExit)
                | Some(Pending::TailscaleLogout)
                | Some(Pending::TailscaleEnable)
                | Some(Pending::TailscaleName)
        );
        let show_sub = self.show_sub.clone();
        let show_sub_add = self.show_sub_add;
        let subscriptions = self.subscriptions.clone();
        let subs_error = self.subs_error.clone();
        let subs_notice = self.subs_notice.clone();
        let sub_action_error = self.sub_action_error.clone();
        let sub_action_notice = self.sub_action_notice.clone();
        let mut sub_name = self.sub_name.clone();
        let mut sub_url = self.sub_url.clone();
        let sub_remove_confirm = self.sub_remove_confirm;
        let loading_subs = self.pending == Some(Pending::Subscriptions)
            || deferred_section == Some(ManageSection::Subscriptions);
        let updating_subs = matches!(
            self.pending,
            Some(Pending::SubUpdate) | Some(Pending::SubUpdateAll)
        );
        let active_group = show_group
            .as_ref()
            .and_then(|tag| groups.iter().find(|group| &group.tag == tag))
            .cloned();
        let mut group_query = self.group_query.clone();
        let mut group_sort_delay = self.group_sort_delay;
        let mut group_reset_scroll = self.group_reset_scroll;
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

        egui::Panel::bottom("navigation")
            .show_separator_line(false)
            .exact_size(NAV_HEIGHT + safe_bottom)
            .frame(egui::Frame::NONE.fill(p.card))
            .show(ui, |ui| {
                navigation_bar(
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
                            manage_section,
                            show_logs,
                            show_rulesets,
                            show_apps,
                            show_app_select,
                            apps_clear_enabled,
                            show_import,
                            show_sub.is_some(),
                            show_sub_add,
                            show_group.is_some(),
                            show_tailscale,
                            show_tailscale_exit.is_some(),
                            show_tailscale_name.is_some(),
                            controls_enabled,
                            &mut action,
                        );
                        ui.add_space(4.0);
                        progress_bar(ui, &p, busy_flag);
                        let sub_page = if show_logs {
                            1
                        } else if show_rulesets {
                            2
                        } else if show_app_select {
                            11
                        } else if show_apps {
                            10
                        } else if show_import {
                            3
                        } else if show_sub_add {
                            4
                        } else if show_sub.is_some() {
                            5
                        } else if show_group.is_some() {
                            6
                        } else if show_tailscale_name.is_some() {
                            9
                        } else if show_tailscale_exit.is_some() {
                            7
                        } else if show_tailscale {
                            8
                        } else {
                            0
                        };
                        let page_sig = (tab as u8, manage_section as u8, sub_page);
                        if page_sig != self.page_sig {
                            self.page_sig = page_sig;
                            self.page_at = Instant::now();
                        }
                        let enter = (self.page_at.elapsed().as_secs_f32() / 0.18).clamp(0.0, 1.0);
                        let enter = 1.0 - (1.0 - enter).powi(3);
                        if enter < 1.0 {
                            ui.ctx().request_repaint_after(Duration::from_millis(16));
                        }
                        // Fade-through for page changes; the app bar and the
                        // progress line stay put.
                        ui.set_opacity(enter);
                        ui.add_space(8.0 * (1.0 - enter));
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
                                            phase_override,
                                            core_mem,
                                            error.as_deref(),
                                            !controls_enabled,
                                            &mut action,
                                        );
                                        ui.add_space(14.0);
                                        traffic_card(
                                            ui,
                                            &p,
                                            status.as_ref().and_then(|s| s.stats.as_ref()),
                                            &speeds,
                                        );
                                        ui.add_space(16.0);
                                        dashboard_list(
                                            ui,
                                            &p,
                                            ip.as_ref(),
                                            ip_pending,
                                            ip_failed,
                                            status
                                                .as_ref()
                                                .map_or("", |state| state.phase.as_str()),
                                            controls_enabled,
                                            &mut action,
                                        );
                                        ui.add_space(24.0);
                                    });
                            }
                            Tab::Profiles => {
                                if show_sub_add {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) =
                                                sub_action_error.as_ref().or(subs_error.as_ref())
                                            {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            }
                                            subscription_add_page(
                                                ui,
                                                &p,
                                                &mut sub_name,
                                                &mut sub_url,
                                                controls_enabled,
                                                &mut action,
                                            );
                                            ui.add_space(24.0);
                                        });
                                } else if let Some(sub) = &active_sub {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) =
                                                sub_action_error.as_ref().or(subs_error.as_ref())
                                            {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            } else if let Some(notice) = sub_action_notice.as_ref()
                                            {
                                                success_banner(ui, &p, notice);
                                                ui.add_space(14.0);
                                            }
                                            subscription_detail_page(
                                                ui,
                                                &p,
                                                sub,
                                                sub_remove_confirm,
                                                controls_enabled,
                                                updating_subs,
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
                                                controls_enabled,
                                                importing,
                                                &mut action,
                                            );
                                            exports_card(
                                                ui,
                                                &p,
                                                &export_files,
                                                exports_error.as_deref(),
                                                loading_exports,
                                                controls_enabled,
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
                                        &search_index,
                                        &delays,
                                        delay_at,
                                        nodes_error.as_deref(),
                                        testing_nodes,
                                        controls_enabled,
                                        &mut group_query,
                                        &mut group_sort_delay,
                                        &mut group_reset_scroll,
                                        &mut action,
                                    );
                                } else {
                                    manage_segments(ui, &p, manage_section, true, &mut action);
                                    ui.add_space(10.0);
                                    match manage_section {
                                        ManageSection::Profiles => profiles_page(
                                            ui,
                                            &p,
                                            &profiles,
                                            profiles_error.as_deref(),
                                            loading_profiles,
                                            notice.as_deref(),
                                            controls_enabled,
                                            &mut action,
                                        ),
                                        ManageSection::Subscriptions => {
                                            egui::ScrollArea::vertical()
                                                .auto_shrink([false, false])
                                                .show(ui, |ui| {
                                                    ui.add_space(6.0);
                                                    if let Some(err) = subs_error
                                                        .as_ref()
                                                        .or(sub_action_error.as_ref())
                                                    {
                                                        error_banner(ui, &p, err);
                                                        ui.add_space(12.0);
                                                    } else if let Some(notice) = subs_notice
                                                        .as_ref()
                                                        .or(sub_action_notice.as_ref())
                                                    {
                                                        success_banner(ui, &p, notice);
                                                        ui.add_space(12.0);
                                                    }
                                                    subscriptions_page(
                                                        ui,
                                                        &p,
                                                        &subscriptions,
                                                        loading_subs,
                                                        updating_subs,
                                                        controls_enabled,
                                                        &mut action,
                                                    );
                                                    ui.add_space(24.0);
                                                });
                                        }
                                        ManageSection::Nodes => nodes_page(
                                            ui,
                                            &p,
                                            &nodes,
                                            &groups,
                                            &delays,
                                            nodes_error.as_deref(),
                                            loading_nodes,
                                            testing_nodes,
                                            groups_expanded,
                                            controls_enabled,
                                            &mut action,
                                        ),
                                    }
                                }
                            }
                            Tab::Settings => {
                                let core_known = status.is_some();
                                let core_running = status
                                    .as_ref()
                                    .is_some_and(|state| state.phase == "connected");
                                if let Some(tag) = &show_tailscale_name {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) =
                                                tailscale_error.as_ref().or(error.as_ref())
                                            {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            } else if let Some(notice) = &tailscale_notice {
                                                success_banner(ui, &p, notice);
                                                ui.add_space(14.0);
                                            }
                                            if !core_known {
                                                tailscale_empty(
                                                    ui,
                                                    &p,
                                                    "正在读取核心状态",
                                                    "正在连接模块。",
                                                );
                                            } else if !core_running {
                                                if tailscale_busy {
                                                    // `apply` restarts the core; the
                                                    // command is still in flight.
                                                    tailscale_empty(
                                                        ui,
                                                        &p,
                                                        "正在重启核心…",
                                                        "配置已写入，核心正在重新启动，请稍候。",
                                                    );
                                                } else {
                                                    tailscale_empty(
                                                        ui,
                                                        &p,
                                                        "核心未运行",
                                                        "启动核心后才能修改设备名称。",
                                                    );
                                                }
                                            } else if tailscale.is_none() {
                                                tailscale_empty(
                                                    ui,
                                                    &p,
                                                    "正在读取 Tailscale 状态",
                                                    "状态随核心每秒刷新。",
                                                );
                                            } else {
                                                tailscale_name_page(
                                                    ui,
                                                    &p,
                                                    tag,
                                                    &mut tailscale_name,
                                                    tailscale_busy,
                                                    controls_enabled,
                                                    &mut action,
                                                );
                                            }
                                            ui.add_space(24.0);
                                        });
                                } else if let Some(tag) = &show_tailscale_exit {
                                    let endpoint = tailscale.as_ref().and_then(|status| {
                                        status.endpoints.iter().find(|item| &item.tag == tag)
                                    });
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) =
                                                tailscale_error.as_ref().or(error.as_ref())
                                            {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            } else if let Some(notice) = &tailscale_notice {
                                                success_banner(ui, &p, notice);
                                                ui.add_space(14.0);
                                            }
                                            if !core_known {
                                                tailscale_empty(
                                                    ui,
                                                    &p,
                                                    "正在读取核心状态",
                                                    "正在连接模块。",
                                                );
                                            } else if !core_running {
                                                tailscale_empty(
                                                    ui,
                                                    &p,
                                                    "核心未运行",
                                                    "启动核心后才能切换 Tailscale 出口节点。",
                                                );
                                            } else if tailscale.is_none() {
                                                // The bridge dropped the last snapshot.
                                                tailscale_empty(
                                                    ui,
                                                    &p,
                                                    "正在读取 Tailscale 状态",
                                                    "状态随核心每秒刷新。",
                                                );
                                            } else {
                                                tailscale_exit_page(
                                                    ui,
                                                    &p,
                                                    tag,
                                                    endpoint,
                                                    core_running,
                                                    tailscale_busy,
                                                    controls_enabled,
                                                    &mut action,
                                                );
                                            }
                                            ui.add_space(24.0);
                                        });
                                } else if show_tailscale {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add_space(10.0);
                                            if let Some(err) =
                                                tailscale_error.as_ref().or(error.as_ref())
                                            {
                                                error_banner(ui, &p, err);
                                                ui.add_space(14.0);
                                            } else if let Some(notice) = &tailscale_notice {
                                                success_banner(ui, &p, notice);
                                                ui.add_space(14.0);
                                            }
                                            tailscale_page(
                                                ui,
                                                &p,
                                                tailscale.as_ref(),
                                                core_known,
                                                core_running,
                                                tailscale_logout_confirm.as_ref(),
                                                tailscale_busy,
                                                controls_enabled,
                                                &mut action,
                                            );
                                            ui.add_space(24.0);
                                        });
                                } else if show_apps {
                                    ui.add_space(10.0);
                                    if let Some(err) = &apps_error {
                                        error_banner(ui, &p, err);
                                        ui.add_space(12.0);
                                    }
                                    if show_app_select {
                                        app_select_page(
                                            ui,
                                            &p,
                                            apps_installed.as_deref(),
                                            apps_installed_error.as_deref(),
                                            apps_saving,
                                            &apps_mode,
                                            &mut apps_selected,
                                            &mut apps_query,
                                            &mut apps_system_tab,
                                            &mut apps_reset_scroll,
                                            controls_enabled,
                                            &mut action,
                                        );
                                    } else {
                                        apps_page(
                                            ui,
                                            &p,
                                            apps_installed.as_deref(),
                                            apps_installed_error.as_deref(),
                                            apps_saved.as_ref(),
                                            apps_loading,
                                            apps_saving,
                                            &apps_mode,
                                            &apps_selected,
                                            controls_enabled,
                                            &mut action,
                                        );
                                    }
                                } else if show_rulesets {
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
                                                controls_enabled,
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
                                    let share_on =
                                        share.as_ref().is_some_and(|share| share.enabled);
                                    let banner_error = share_error
                                        .as_deref()
                                        .or(apps_error.as_deref())
                                        .or(error.as_deref());
                                    let banner_notice =
                                        share_notice.as_deref().or(notice.as_deref());
                                    let apps_summary = apps_summary_text(
                                        apps_saved.as_ref(),
                                        apps_loading,
                                        core_known,
                                        core_running,
                                    );
                                    settings_page(
                                        ui,
                                        &p,
                                        autostart,
                                        share.as_ref(),
                                        loading_share,
                                        toggling_share,
                                        refreshing_share,
                                        core_known,
                                        core_running,
                                        share_on,
                                        banner_error,
                                        banner_notice,
                                        tailscale.as_ref(),
                                        &apps_summary,
                                        controls_enabled,
                                        &mut action,
                                    );
                                }
                            }
                        }
                    });
            });

        self.search_index = search_index;
        self.apps_installed = apps_installed;
        self.apps_selected = apps_selected;
        if apps_query != self.apps_query {
            self.apps_query = apps_query;
        }
        self.apps_system_tab = apps_system_tab;
        if apps_reset_scroll != self.apps_reset_scroll {
            self.apps_reset_scroll = apps_reset_scroll;
        }
        if sub_name != self.sub_name {
            self.sub_name = sub_name;
        }
        if tailscale_name != self.tailscale_name {
            self.tailscale_name = tailscale_name;
        }
        if sub_url != self.sub_url {
            self.sub_url = sub_url;
        }
        if group_query != self.group_query {
            self.group_query = group_query;
        }
        if group_sort_delay != self.group_sort_delay {
            self.group_sort_delay = group_sort_delay;
        }
        if group_reset_scroll != self.group_reset_scroll {
            self.group_reset_scroll = group_reset_scroll;
        }
        if let Some(action) = action {
            self.do_action(ui.ctx(), action, true);
        }

        if self.toast.is_some() {
            let age = self.toast_at.elapsed().as_secs_f32();
            if age >= 2.2 {
                self.toast = None;
            } else {
                let fade_in = (age / 0.15).clamp(0.0, 1.0);
                let fade_out = ((2.2 - age) / 0.18).clamp(0.0, 1.0);
                let alpha = fade_in.min(fade_out);
                let ease = 1.0 - (1.0 - fade_in).powi(3);
                let bg = with_alpha(p.on_page, (alpha * 255.0).round() as u8);
                let fg = with_alpha(p.page, (alpha * 255.0).round() as u8);
                let text = self.toast.as_deref().unwrap_or_default();
                let toast_seq = self.toast_seq;
                egui::Area::new(egui::Id::new(("sb4a-toast", toast_seq)))
                    .interactable(false)
                    .anchor(
                        egui::Align2::CENTER_BOTTOM,
                        egui::vec2(0.0, -(NAV_HEIGHT + safe_bottom + 16.0) + 8.0 * (1.0 - ease)),
                    )
                    .show(ui.ctx(), |ui| {
                        egui::Frame::NONE
                            .fill(bg)
                            .corner_radius(egui::CornerRadius::same(12))
                            .inner_margin(egui::Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(text).size(13.0).color(fg));
                            });
                    });
                let wait = if alpha < 0.999 { 16 } else { 150 };
                ui.ctx().request_repaint_after(Duration::from_millis(wait));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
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
    AppsStatus,
    AppsSet,
    Start,
    Stop,
    Restart,
    Autostart(bool),
    TailscaleExit,
    TailscaleLogout,
    TailscaleEnable,
    TailscaleName,
}

impl Pending {
    /// Pure reads update data; they must never dim the page, block the app
    /// bar, or make a tap wait.
    fn is_read(&self) -> bool {
        matches!(
            self,
            Pending::Logs
                | Pending::Profiles
                | Pending::Nodes
                | Pending::Subscriptions
                | Pending::Exports
                | Pending::ShareStatus
                | Pending::Rulesets
                | Pending::AppsStatus
        )
    }
}

enum UiAction {
    RefreshLogs,
    Start,
    Stop,
    Restart,
    Autostart(bool),
    Tab(Tab),
    Section(ManageSection),
    OpenLogs,
    RefreshNodes,
    OpenGroup(String),
    ToggleGroups,
    TestNodes,
    SelectNode { group: String, tag: String },
    UseProfile(String),
    OpenImport,
    OpenRulesets,
    RefreshRulesets,
    OpenApps,
    OpenAppSelect,
    RefreshApps,
    SetAppsMode(String),
    ToggleApp(String),
    SelectDomesticApps,
    ClearAppSelection,
    SaveApps,
    OpenSubDetail(String),
    OpenSubAdd,
    ReadSubClipboard,
    AddSub,
    UpdateSub(String),
    UpdateAllSubs,
    ConfirmRemoveSub,
    RemoveSub(String),
    ReadClipboard,
    ImportConfig,
    ImportFile(String),
    ExportConfig,
    SetShare(bool),
    RefreshShareRouting,
    UpdateRulesets,
    OpenTailscale,
    OpenTailscaleExit(String),
    OpenTailscaleName(String),
    SetTailscaleExit { endpoint: String, stable_id: String },
    SetTailscaleName(String),
    EnableTailscale,
    ArmTailscaleLogout(String),
    TailscaleLogout(String),
    OpenTailscaleLogin(String),
    Back,
}

impl UiAction {
    /// UI-only actions that need no CLI pipe and can run while a read is in
    /// flight without disturbing it.
    fn is_local(&self) -> bool {
        matches!(
            self,
            UiAction::Back
                | UiAction::ToggleGroups
                | UiAction::OpenGroup(_)
                | UiAction::OpenSubDetail(_)
                | UiAction::OpenSubAdd
                | UiAction::ConfirmRemoveSub
                | UiAction::OpenAppSelect
                | UiAction::SetAppsMode(_)
                | UiAction::ToggleApp(_)
                | UiAction::SelectDomesticApps
                | UiAction::ClearAppSelection
                | UiAction::ReadClipboard
                | UiAction::ReadSubClipboard
                | UiAction::OpenTailscale
                | UiAction::OpenTailscaleExit(_)
                | UiAction::OpenTailscaleName(_)
                | UiAction::ArmTailscaleLogout(_)
                | UiAction::OpenTailscaleLogin(_)
        )
    }
}

fn card(ui: &mut egui::Ui, p: &Palette, height: f32) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(RADIUS), p.card);
    rect
}

fn list_surface(ui: &mut egui::Ui, p: &Palette, rows: usize, row_height: f32) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), rows as f32 * row_height),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(GROUP_RADIUS), p.card);
    rect
}

fn list_row_rect(rect: egui::Rect, index: usize, row_height: f32) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.top() + index as f32 * row_height),
        egui::vec2(rect.width(), row_height),
    )
}

fn row_corner(index: usize, rows: usize) -> egui::CornerRadius {
    let radius = GROUP_RADIUS as u8;
    egui::CornerRadius {
        nw: if index == 0 { radius } else { 0 },
        ne: if index == 0 { radius } else { 0 },
        sw: if index + 1 == rows { radius } else { 0 },
        se: if index + 1 == rows { radius } else { 0 },
    }
}

fn row_divider(ui: &egui::Ui, p: &Palette, rect: egui::Rect, index: usize, row_height: f32) {
    if index == 0 {
        return;
    }
    let y = rect.top() + index as f32 * row_height;
    ui.painter().line_segment(
        [
            egui::pos2(rect.left() + 16.0, y),
            egui::pos2(rect.right() - 16.0, y),
        ],
        egui::Stroke::new(1.0, p.outline_variant),
    );
}

fn row_press(
    ui: &egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    response: &egui::Response,
) {
    let pressed = response.is_pointer_button_down_on() || response.hovered();
    let t = ui.ctx().animate_bool_with_time(
        response.id.with("row-press"),
        pressed,
        if pressed { 0.09 } else { 0.2 },
    );
    if t > 0.0 {
        ui.painter().rect_filled(
            rect,
            row_corner(index, rows),
            with_alpha(p.on_page, (26.0 * t) as u8),
        );
    }
}

fn section_header(ui: &mut egui::Ui, p: &Palette, title: &str) {
    section_header_note(ui, p, title, "");
}

fn section_header_note(ui: &mut egui::Ui, p: &Palette, title: &str, note: &str) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::hover());
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + 4.0, rect.center().y),
        title,
        egui::FontId::proportional(14.0),
        p.on_page_variant,
        egui::Align2::LEFT_CENTER,
    );
    if !note.is_empty() {
        ui.painter().text(
            egui::pos2(rect.right() - 4.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            note,
            egui::FontId::proportional(12.0),
            p.on_page_variant,
        );
    }
}

/// A section header whose trailing 显示全部 / 收起 control expands the section
/// in place. The control never moves, so expanding cannot teleport the row
/// the operator just tapped.
fn section_header_toggle(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    expanded: bool,
    action: &mut Option<UiAction>,
) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::click());
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + 4.0, rect.center().y),
        title,
        egui::FontId::proportional(14.0),
        p.on_page_variant,
        egui::Align2::LEFT_CENTER,
    );
    let label = if expanded { "收起" } else { "显示全部" };
    let pressed = response.is_pointer_button_down_on();
    let t = ui.ctx().animate_bool_with_time(
        response.id.with("press"),
        pressed,
        if pressed { 0.09 } else { 0.2 },
    );
    let color = mix(p.primary, p.on_page, 0.18 * t);
    let font = egui::FontId::proportional(13.0);
    let label_width = text_width(ui, label, font.clone());
    let chevron_x = rect.right() - 10.0;
    text_semibold(
        ui.painter(),
        egui::pos2(chevron_x - 10.0 - label_width, rect.center().y),
        label,
        font,
        color,
        egui::Align2::LEFT_CENTER,
    );
    draw_chevron_vertical(
        ui.painter(),
        egui::pos2(chevron_x, rect.center().y),
        expanded,
        color,
    );
    if response.clicked() {
        *action = Some(UiAction::ToggleGroups);
    }
    response.on_hover_text(if expanded {
        "收起代理组"
    } else {
        "显示全部代理组"
    });
}

fn app_bar(
    ui: &mut egui::Ui,
    p: &Palette,
    tab: Tab,
    manage_section: ManageSection,
    show_logs: bool,
    show_rulesets: bool,
    show_apps: bool,
    show_app_select: bool,
    apps_clear_enabled: bool,
    show_import: bool,
    show_sub_detail: bool,
    show_sub_add: bool,
    show_group: bool,
    show_tailscale: bool,
    show_tailscale_exit: bool,
    show_tailscale_name: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let subpage = show_logs
        || show_rulesets
        || show_apps
        || show_import
        || show_group
        || show_sub_detail
        || show_sub_add
        || show_tailscale
        || show_tailscale_exit
        || show_tailscale_name;
    let title = if show_sub_add {
        "添加订阅"
    } else if show_sub_detail {
        "订阅详情"
    } else if show_import {
        "导入配置"
    } else if show_group {
        "代理组"
    } else if show_tailscale_name {
        "设备名称"
    } else if show_tailscale_exit {
        "出口节点"
    } else if show_tailscale {
        "Tailscale"
    } else if show_rulesets {
        "规则集"
    } else if show_app_select {
        "选择应用"
    } else if show_apps {
        "应用分流"
    } else if show_logs {
        "日志"
    } else {
        tab.title()
    };
    ui.horizontal(|ui| {
        ui.set_height(64.0);
        if subpage && back_button(ui, p).clicked() {
            *action = Some(UiAction::Back);
        }
        let title_font = egui::FontId::proportional(22.0);
        let title_width = text_width(ui, title, title_font.clone()).max(1.0);
        let (title_rect, _) =
            ui.allocate_exact_size(egui::vec2(title_width, 64.0), egui::Sense::hover());
        text_semibold(
            ui.painter(),
            egui::pos2(title_rect.left(), title_rect.center().y),
            title,
            title_font,
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if show_import
                || show_group
                || show_sub_detail
                || show_sub_add
                || show_tailscale
                || show_tailscale_exit
                || show_tailscale_name
            {
                return;
            }
            if show_logs {
                if refresh_button(ui, p, enabled).clicked() {
                    *action = Some(UiAction::RefreshLogs);
                }
            } else if show_rulesets {
                if refresh_button(ui, p, enabled).clicked() {
                    *action = Some(UiAction::RefreshRulesets);
                }
            } else if show_apps {
                if show_app_select
                    && app_bar_text_button(ui, p, "清空", apps_clear_enabled).clicked()
                {
                    *action = Some(UiAction::ClearAppSelection);
                }
                if refresh_button(ui, p, enabled).clicked() {
                    *action = Some(UiAction::RefreshApps);
                }
            } else if tab == Tab::Profiles {
                match manage_section {
                    ManageSection::Subscriptions => {
                        if add_button(ui, p, enabled, "添加订阅").clicked() {
                            *action = Some(UiAction::OpenSubAdd);
                        }
                    }
                    ManageSection::Nodes => {
                        if refresh_button(ui, p, enabled).clicked() {
                            *action = Some(UiAction::RefreshNodes);
                        }
                    }
                    ManageSection::Profiles => {}
                }
            }
        });
    });
}

fn back_button(ui: &mut egui::Ui, p: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::click());
    if response.hovered() || response.is_pointer_button_down_on() {
        ui.painter().circle_filled(
            rect.center(),
            20.0,
            with_alpha(
                p.on_page,
                if response.is_pointer_button_down_on() {
                    14
                } else {
                    8
                },
            ),
        );
    }
    let color = p.on_page_variant;
    let center = rect.center();
    ui.painter().line_segment(
        [
            center + egui::vec2(5.0, -8.0),
            center + egui::vec2(-3.0, 0.0),
        ],
        egui::Stroke::new(2.0, color),
    );
    ui.painter().line_segment(
        [
            center + egui::vec2(-3.0, 0.0),
            center + egui::vec2(5.0, 8.0),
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
    let pressed = enabled && (response.hovered() || response.is_pointer_button_down_on());
    let t = ui.ctx().animate_bool_with_time(
        response.id.with("press"),
        pressed,
        if response.is_pointer_button_down_on() {
            0.09
        } else {
            0.2
        },
    );
    if t > 0.0 {
        ui.painter()
            .circle_filled(rect.center(), 20.0, with_alpha(p.on_page, (14.0 * t) as u8));
    }
    let color = if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    glyph(ui.painter(), rect.center(), color);
    response.on_hover_text(hint)
}

fn app_bar_text_button(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let font = egui::FontId::proportional(14.0);
    let width = (text_width(ui, label, font.clone()) + 24.0).max(56.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 48.0), sense);
    let pressed = enabled && (response.hovered() || response.is_pointer_button_down_on());
    let t = ui.ctx().animate_bool_with_time(
        response.id.with("press"),
        pressed,
        if response.is_pointer_button_down_on() {
            0.09
        } else {
            0.2
        },
    );
    if t > 0.0 {
        let pill = egui::Rect::from_center_size(rect.center(), egui::vec2(width - 4.0, 40.0));
        ui.painter().rect_filled(
            pill,
            egui::CornerRadius::same(20),
            with_alpha(p.on_page, (14.0 * t) as u8),
        );
    }
    let color = if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    text_semibold(
        ui.painter(),
        rect.center(),
        label,
        font,
        color,
        egui::Align2::CENTER_CENTER,
    );
    response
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
        .corner_radius(egui::CornerRadius::same(GROUP_RADIUS))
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
        .corner_radius(egui::CornerRadius::same(GROUP_RADIUS))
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

fn warn_banner(ui: &mut egui::Ui, p: &Palette, warning: &str) {
    egui::Frame::NONE
        .fill(p.warn_container)
        .corner_radius(egui::CornerRadius::same(GROUP_RADIUS))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(warning)
                    .size(13.0)
                    .color(p.on_warn_container),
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
        "connected" => "已连接 · 自动刷新".to_owned(),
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
    let font = egui::FontId::proportional(12.0);
    let text_w = text_width(ui, label, font.clone());
    let width = 12.0 + if dot { 12.0 } else { 0.0 } + text_w + 12.0;
    let rect = egui::Rect::from_min_size(pos, egui::vec2(width, 28.0));
    let (bg, fg) = chip_colors(p, tone);
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(RADIUS), bg);
    let mut x = rect.left() + 12.0;
    if dot {
        ui.painter()
            .circle_filled(egui::pos2(x + 2.5, rect.center().y), 2.5, fg);
        x += 12.0;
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
    let press = ui.ctx().animate_bool_with_time(
        response.id.with("press"),
        enabled && response.is_pointer_button_down_on(),
        if response.is_pointer_button_down_on() {
            0.08
        } else {
            0.16
        },
    );
    let scale = 1.0 - 0.03 * press;
    let radius = 40.0 * scale;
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
    draw_play_pause(ui.painter(), rect.center(), 24.0 * scale, ink, t);
    response.on_hover_text(if running { "停止" } else { "启动" })
}

fn status_card(
    ui: &mut egui::Ui,
    p: &Palette,
    state: Option<&State>,
    phase_override: Option<&str>,
    core_mem: Option<CoreMem>,
    error: Option<&str>,
    busy: bool,
    action: &mut Option<UiAction>,
) {
    let rect = card(ui, p, 184.0);
    let pad = 20.0;
    let actual = state.map(|s| s.phase.as_str()).unwrap_or("");
    let phase = phase_override.unwrap_or(actual);
    let connected = actual == "connected";
    let in_between = matches!(actual, "starting" | "stopping");
    let running = connected || in_between;
    let enabled = !busy;

    let left = rect.left() + pad;
    let top = rect.top() + pad;
    let (chip_label, tone, dot) = if phase.is_empty() && error.is_some() {
        ("错误", ChipTone::Error, false)
    } else {
        status_chip(phase)
    };
    chip(ui, p, egui::pos2(left, top), chip_label, tone, dot);

    let profile = state
        .map(|s| s.profile_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("—");
    let profile = display_tag(profile);
    let max_width = (rect.width() - pad * 2.0 - 88.0 - 24.0).max(80.0);
    let (profile_text, profile_font) = fit_text(ui, &profile, 28.0, 19.0, max_width);
    let profile_y = top + 46.0;
    let profile_width = text_width(ui, &profile_text, profile_font.clone());
    let profile_color = if running {
        p.on_page
    } else {
        p.on_page_variant
    };
    ui.painter().text(
        egui::pos2(left, profile_y),
        egui::Align2::LEFT_CENTER,
        &profile_text,
        profile_font,
        profile_color,
    );
    draw_chevron(
        ui.painter(),
        egui::pos2(left + profile_width + 12.0, profile_y),
        p.on_page_variant,
    );
    let profile_hit = egui::Rect::from_min_size(
        egui::pos2(left, profile_y - 24.0),
        egui::vec2(profile_width + 28.0, 48.0),
    );
    let profile_response = ui.interact(
        profile_hit,
        ui.scope_id().with("status-profile"),
        egui::Sense::click(),
    );
    if profile_response.clicked() {
        *action = Some(UiAction::Section(ManageSection::Profiles));
    }

    let sub = if phase.is_empty() && error.is_some() {
        "无法读取状态".to_owned()
    } else {
        status_sub(phase)
    };
    ui.painter().text(
        egui::pos2(left, profile_y + 30.0),
        egui::Align2::LEFT_CENTER,
        sub,
        egui::FontId::proportional(14.0),
        p.on_page_variant,
    );

    let cell_bottom = rect.bottom() - pad;
    let data_x = left + 92.0;
    let label_font = egui::FontId::proportional(12.0);
    ui.painter().text(
        egui::pos2(left, cell_bottom - 34.0),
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
        egui::pos2(left, cell_bottom - 13.0),
        egui::Align2::LEFT_CENTER,
        &process_text,
        font_for(&process_text, 16.0),
        process_color,
    );
    ui.painter().text(
        egui::pos2(data_x, cell_bottom - 13.0),
        egui::Align2::LEFT_CENTER,
        &data_text,
        font_for(&data_text, 16.0),
        data_color,
    );

    let toggle_center = egui::pos2(rect.right() - pad - 40.0, rect.center().y);
    let toggle_rect = egui::Rect::from_center_size(toggle_center, egui::vec2(80.0, 80.0));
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
    let series = if up {
        mix(p.primary, p.card, 0.45)
    } else {
        p.primary
    };
    let x = rect.left();
    let y = rect.top();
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
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );

    let chart = egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - 32.0),
        egui::pos2(rect.right(), rect.bottom()),
    );
    draw_chart(ui.painter(), chart, history, series);

    if let Some(speed) = speed {
        let (value, unit) = speed_parts(speed);
        let figure_font = bold_font(24.0);
        ui.painter().text(
            egui::pos2(x, y + 18.0),
            egui::Align2::LEFT_TOP,
            &value,
            figure_font.clone(),
            p.on_page,
        );
        let value_width = text_width(ui, &value, figure_font);
        ui.painter().text(
            egui::pos2(x + value_width + 3.0, y + 31.0),
            egui::Align2::LEFT_TOP,
            unit,
            egui::FontId::proportional(11.0),
            p.on_page_variant,
        );
    } else {
        ui.painter().text(
            egui::pos2(x, y + 18.0),
            egui::Align2::LEFT_TOP,
            "—",
            egui::FontId::proportional(22.0),
            p.on_page_variant,
        );
    }
    let total = match total {
        Some(total) => format!("总计 {}", fmt_bytes(total)),
        None => "总计 —".to_owned(),
    };
    ui.painter().text(
        egui::pos2(x, y + 52.0),
        egui::Align2::LEFT_TOP,
        total,
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
}

fn traffic_card(ui: &mut egui::Ui, p: &Palette, stats: Option<&Stats>, speeds: &Speeds) {
    let rect = card(ui, p, 164.0);
    let pad = 18.0;
    let left = rect.left() + pad;
    let top = rect.top() + pad;
    draw_speed_glyph(
        ui.painter(),
        egui::pos2(left + 8.0, top + 10.0),
        p.on_page_variant,
    );
    text_semibold(
        ui.painter(),
        egui::pos2(left + 20.0, top + 10.0),
        "网络流量",
        egui::FontId::proportional(16.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );

    let columns_top = top + 34.0;
    let column_height = rect.bottom() - pad - columns_top;
    let gap = 24.0;
    let column_width = (rect.width() - pad * 2.0 - gap) / 2.0;
    let divider_x = left + column_width + gap / 2.0;
    ui.painter().line_segment(
        [
            egui::pos2(divider_x, columns_top),
            egui::pos2(divider_x, rect.bottom() - pad),
        ],
        egui::Stroke::new(1.0, p.outline_variant),
    );
    let tx = stats.map(|s| s.tx);
    let rx = stats.map(|s| s.rx);
    speed_tile(
        ui,
        p,
        egui::Rect::from_min_size(
            egui::pos2(left, columns_top),
            egui::vec2(column_width, column_height),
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
            egui::pos2(left + column_width + gap, columns_top),
            egui::vec2(column_width, column_height),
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

fn draw_chevron_vertical(
    painter: &egui::Painter,
    center: egui::Pos2,
    up: bool,
    color: egui::Color32,
) {
    let dy = if up { -2.5 } else { 2.5 };
    let stroke = egui::Stroke::new(1.6, color);
    painter.line_segment(
        [
            egui::pos2(center.x - 5.0, center.y - dy),
            egui::pos2(center.x, center.y + dy),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(center.x, center.y + dy),
            egui::pos2(center.x + 5.0, center.y - dy),
        ],
        stroke,
    );
}

fn dashboard_list(
    ui: &mut egui::Ui,
    p: &Palette,
    ip: Option<&IpInfo>,
    loading: bool,
    failed: bool,
    phase: &str,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    const ROW: f32 = 64.0;
    let rows = 2;
    let rect = list_surface(ui, p, rows, ROW);
    let row0 = list_row_rect(rect, 0, ROW);
    let row1 = list_row_rect(rect, 1, ROW);
    let badge =
        |ui: &egui::Ui, row: egui::Rect, glyph: fn(&egui::Painter, egui::Rect, egui::Color32)| {
            let center = egui::pos2(row.left() + 16.0 + 18.0, row.center().y);
            ui.painter().circle_filled(center, 18.0, p.tone);
            glyph(
                ui.painter(),
                egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0)),
                p.on_page_variant,
            );
            row.left() + 16.0 + 36.0 + 12.0
        };

    let text_x = badge(ui, row0, draw_globe_glyph);
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, row0.center().y - 10.0),
        "出口 IP",
        egui::FontId::proportional(14.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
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
        egui::pos2(text_x, row0.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        &meta,
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
    let (figure, color) = match ip {
        Some(info) if !info.ip.is_empty() => (info.ip.as_str(), p.on_page),
        _ => ("—", p.on_page_variant),
    };
    let max_ip = (row0.width() - (text_x - row0.left()) - 16.0 - 96.0).max(80.0);
    let (figure, font) = fit_text(ui, figure, 15.0, 11.0, max_ip);
    ui.painter().text(
        egui::pos2(row0.right() - 16.0, row0.center().y),
        egui::Align2::RIGHT_CENTER,
        figure,
        font,
        color,
    );

    row_divider(ui, p, rect, 1, ROW);
    let response = ui.interact(
        row1,
        ui.scope_id().with("restart-row"),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    row_press(ui, p, row1, 1, rows, &response);
    let text_x = badge(ui, row1, draw_refresh_icon);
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
        egui::pos2(text_x, row1.center().y - 10.0),
        "重启服务",
        egui::FontId::proportional(14.0),
        ink,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(text_x, row1.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        "重新启动 sing-box 核心",
        egui::FontId::proportional(12.0),
        soft,
    );
    if response.clicked() {
        *action = Some(UiAction::Restart);
    }
}

fn draw_refresh_icon(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    draw_refresh(painter, rect.center(), 7.0, color);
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

fn settings_switch_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    id: &str,
    title: &str,
    subtitle: &str,
    on: bool,
    enabled: bool,
    glyph: fn(&egui::Painter, egui::Rect, egui::Color32),
) -> bool {
    let response = ui.interact(
        rect,
        ui.scope_id().with((id, "row")),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    row_press(ui, p, rect, index, rows, &response);
    let center = egui::pos2(rect.left() + 16.0 + 18.0, rect.center().y);
    ui.painter().circle_filled(center, 18.0, p.tone);
    glyph(
        ui.painter(),
        egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0)),
        if enabled {
            p.on_page_variant
        } else {
            p.on_page_variant.gamma_multiply(0.38)
        },
    );
    let text_x = rect.left() + 16.0 + 36.0 + 12.0;
    let ink = if enabled {
        p.on_page
    } else {
        p.on_page.gamma_multiply(0.38)
    };
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        title,
        egui::FontId::proportional(15.0),
        ink,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        egui::FontId::proportional(12.0),
        if enabled {
            p.on_page_variant
        } else {
            p.on_page_variant.gamma_multiply(0.38)
        },
    );
    let switch_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 16.0 - 26.0, rect.center().y),
        egui::vec2(52.0, 48.0),
    );
    let switch = switch_at(ui, p, id, switch_rect, on, enabled);
    switch.clicked() || response.clicked()
}

fn settings_action_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    title: &str,
    subtitle: &str,
    enabled: bool,
) -> bool {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("settings-action", index)),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    row_press(ui, p, rect, index, rows, &response);
    let center = egui::pos2(rect.left() + 16.0 + 18.0, rect.center().y);
    ui.painter().circle_filled(center, 18.0, p.tone);
    draw_refresh(
        ui.painter(),
        center,
        7.0,
        if enabled {
            p.primary
        } else {
            p.primary.gamma_multiply(0.38)
        },
    );
    let text_x = rect.left() + 16.0 + 36.0 + 12.0;
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        title,
        egui::FontId::proportional(15.0),
        if enabled {
            p.on_page
        } else {
            p.on_page.gamma_multiply(0.38)
        },
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
    response.clicked()
}

fn settings_link_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    title: &str,
    subtitle: &str,
    glyph: fn(&egui::Painter, egui::Rect, egui::Color32),
    enabled: bool,
) -> bool {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("settings-link", title)),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    row_press(ui, p, rect, index, rows, &response);
    let center = egui::pos2(rect.left() + 16.0 + 18.0, rect.center().y);
    ui.painter().circle_filled(center, 18.0, p.tone);
    glyph(
        ui.painter(),
        egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0)),
        p.on_page_variant,
    );
    let text_x = rect.left() + 16.0 + 36.0 + 12.0;
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        title,
        egui::FontId::proportional(15.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let subtitle_width = (rect.right() - 34.0 - text_x).max(60.0);
    let (subtitle, subtitle_font) = fit_text(ui, subtitle, 12.0, 10.0, subtitle_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        subtitle_font,
        p.on_page_variant,
    );
    draw_chevron(
        ui.painter(),
        egui::pos2(rect.right() - 18.0, rect.center().y),
        p.on_page_variant,
    );
    response.clicked()
}

#[allow(clippy::too_many_arguments)]
fn settings_page(
    ui: &mut egui::Ui,
    p: &Palette,
    autostart: bool,
    share: Option<&ShareInfo>,
    loading_share: bool,
    toggling_share: bool,
    refreshing_share: bool,
    core_known: bool,
    core_running: bool,
    share_on: bool,
    banner_error: Option<&str>,
    banner_notice: Option<&str>,
    tailscale: Option<&TailscaleStatus>,
    apps_summary: &str,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.0);
            if let Some(err) = banner_error {
                error_banner(ui, p, err);
                ui.add_space(12.0);
            } else if let Some(notice) = banner_notice {
                success_banner(ui, p, notice);
                ui.add_space(12.0);
            }

            section_header(ui, p, "连接");
            let can_refresh = share_on && core_running && share.is_some_and(|share| share.refresh);
            let rows = if can_refresh { 3 } else { 2 };
            let group = list_surface(ui, p, rows, 72.0);
            let row0 = list_row_rect(group, 0, 72.0);
            if settings_switch_row(
                ui,
                p,
                row0,
                0,
                rows,
                "autostart-row",
                "开机自启",
                if autostart {
                    "随系统启动"
                } else {
                    "仅手动启动"
                },
                autostart,
                enabled,
                draw_power_glyph,
            ) {
                *action = Some(UiAction::Autostart(!autostart));
            }
            row_divider(ui, p, group, 1, 72.0);
            let row1 = list_row_rect(group, 1, 72.0);
            let share_subtitle = if toggling_share {
                "正在切换…"
            } else if share.is_none() && loading_share {
                "正在读取…"
            } else if share.is_none() {
                "状态读取失败"
            } else if share_on && !core_running {
                "已开启，核心未运行"
            } else if share_on {
                "已开启，热点设备自动分流"
            } else {
                "热点设备连接后自动分流"
            };
            let share_ready = enabled && !toggling_share && share.is_some();
            if settings_switch_row(
                ui,
                p,
                row1,
                1,
                rows,
                "share-row",
                "热点共享",
                share_subtitle,
                share_on,
                share_ready,
                draw_share_glyph,
            ) {
                *action = Some(UiAction::SetShare(!share_on));
            }
            if can_refresh {
                row_divider(ui, p, group, 2, 72.0);
                let row2 = list_row_rect(group, 2, 72.0);
                if settings_action_row(
                    ui,
                    p,
                    row2,
                    2,
                    rows,
                    if refreshing_share {
                        "正在重新应用…"
                    } else {
                        "重新应用共享规则"
                    },
                    "Wi-Fi 或移动数据切换后重新分流",
                    enabled && !refreshing_share,
                ) {
                    *action = Some(UiAction::RefreshShareRouting);
                }
            }

            ui.add_space(16.0);
            section_header(ui, p, "Tailscale");
            let group = list_surface(ui, p, 1, 64.0);
            let row = list_row_rect(group, 0, 64.0);
            let summary = tailscale_summary(tailscale, core_known, core_running);
            if settings_link_row(
                ui,
                p,
                row,
                0,
                1,
                "状态与登录",
                &summary,
                draw_tailscale_glyph,
                enabled,
            ) {
                *action = Some(UiAction::OpenTailscale);
            }

            ui.add_space(16.0);
            section_header(ui, p, "分流");
            let group = list_surface(ui, p, 1, 64.0);
            let row = list_row_rect(group, 0, 64.0);
            if settings_link_row(
                ui,
                p,
                row,
                0,
                1,
                "应用分流",
                apps_summary,
                draw_apps_glyph,
                enabled,
            ) {
                *action = Some(UiAction::OpenApps);
            }

            ui.add_space(16.0);
            section_header(ui, p, "维护");
            let group = list_surface(ui, p, 2, 64.0);
            let row0 = list_row_rect(group, 0, 64.0);
            if settings_link_row(
                ui,
                p,
                row0,
                0,
                2,
                "规则集",
                "查看并更新配置引用的规则集",
                draw_ruleset_glyph,
                enabled,
            ) {
                *action = Some(UiAction::OpenRulesets);
            }
            row_divider(ui, p, group, 1, 64.0);
            let row1 = list_row_rect(group, 1, 64.0);
            if settings_link_row(
                ui,
                p,
                row1,
                1,
                2,
                "日志",
                "最近 300 行核心输出",
                draw_log_glyph,
                enabled,
            ) {
                *action = Some(UiAction::OpenLogs);
            }

            ui.add_space(16.0);
            section_header(ui, p, "关于");
            let group = list_surface(ui, p, 1, 72.0);
            let row = list_row_rect(group, 0, 72.0);
            let center = egui::pos2(row.left() + 16.0 + 18.0, row.center().y);
            ui.painter().circle_filled(center, 18.0, p.primary);
            draw_play_pause(
                ui.painter(),
                center + egui::vec2(1.0, 0.0),
                12.0,
                p.on_primary,
                0.0,
            );
            let text_x = row.left() + 16.0 + 36.0 + 12.0;
            text_semibold(
                ui.painter(),
                egui::pos2(text_x, row.center().y - 10.0),
                "sb4a",
                egui::FontId::proportional(15.0),
                p.on_page,
                egui::Align2::LEFT_CENTER,
            );
            ui.painter().text(
                egui::pos2(text_x, row.center().y + 11.0),
                egui::Align2::LEFT_CENTER,
                format!("Android 管理端 v{} · GPL-3.0", env!("CARGO_PKG_VERSION")),
                egui::FontId::proportional(12.0),
                p.on_page_variant,
            );
            ui.painter().text(
                egui::pos2(row.right() - 16.0, row.center().y),
                egui::Align2::RIGHT_CENTER,
                "sing-box",
                font_for("sing-box", 12.0),
                p.on_page_variant,
            );
            ui.add_space(24.0);
        });
}

fn tailscale_summary(
    tailscale: Option<&TailscaleStatus>,
    core_known: bool,
    core_running: bool,
) -> String {
    if !core_known {
        return "正在读取状态".to_owned();
    }
    if !core_running {
        return "核心未运行".to_owned();
    }
    let Some(status) = tailscale else {
        return "正在读取状态".to_owned();
    };
    if status.endpoints.is_empty() {
        return "当前配置没有 Tailscale 端点".to_owned();
    }
    let total = status.endpoints.len();
    if let Some(endpoint) = status.endpoints.iter().find(|item| item.state == "Running") {
        let mut summary = if total > 1 {
            let connected = status
                .endpoints
                .iter()
                .filter(|item| item.state == "Running")
                .count();
            format!("{connected}/{total} 个端点已连接")
        } else {
            "已连接".to_owned()
        };
        if !endpoint.network.is_empty() {
            summary.push_str(" · ");
            summary.push_str(&endpoint.network);
        }
        return summary;
    }
    if status
        .endpoints
        .iter()
        .any(|item| item.state == "NeedsLogin")
    {
        return if total > 1 {
            format!("{total} 个端点 · 需要登录")
        } else {
            "需要登录".to_owned()
        };
    }
    tailscale_state_text(&status.endpoints[0].state).to_owned()
}

fn tailscale_state_text(state: &str) -> &'static str {
    match state {
        "Running" => "已连接",
        "NeedsLogin" => "需要登录",
        "NeedsMachineAuth" => "等待设备批准",
        "Starting" => "正在启动",
        "Stopped" => "已停止",
        "InUseOtherUser" => "被其他实例占用",
        "NoState" => "未初始化",
        "Unavailable" => "状态不可用",
        "" => "正在读取",
        _ => "状态未知",
    }
}

fn tailscale_state_colors(p: &Palette, state: &str) -> (egui::Color32, egui::Color32) {
    match state {
        "Running" => (p.ok_container, p.on_ok_container),
        "NeedsLogin" | "NeedsMachineAuth" => (p.warn_container, p.on_warn_container),
        "Unavailable" => (p.error_container, p.on_error_container),
        _ => (p.tone2, p.on_page_variant),
    }
}

fn tailscale_note(ui: &mut egui::Ui, p: &Palette, text: &str) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover());
    let (text, font) = fit_text(ui, text, 12.0, 10.0, rect.width() - 8.0);
    ui.painter().text(
        egui::pos2(rect.left() + 4.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        font,
        p.on_page_variant,
    );
}

fn tailscale_empty(ui: &mut egui::Ui, p: &Palette, title: &str, subtitle: &str) {
    let rect = list_surface(ui, p, 1, 124.0);
    let (title, title_font) = fit_text(ui, title, 16.0, 13.0, rect.width() - 40.0);
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + 20.0, rect.top() + 44.0),
        &title,
        title_font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let (subtitle, subtitle_font) = fit_text(ui, subtitle, 12.0, 10.0, rect.width() - 40.0);
    ui.painter().text(
        egui::pos2(rect.left() + 20.0, rect.top() + 74.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        subtitle_font,
        p.on_page_variant,
    );
}

fn tailscale_exit_name(endpoint: &TailscaleEndpoint) -> String {
    let Some(exit) = &endpoint.exit_node else {
        return "不使用".to_owned();
    };
    if !exit.hostname.is_empty() {
        return exit.hostname.clone();
    }
    if let Some(option) = endpoint
        .exit_node_options
        .iter()
        .find(|option| option.stable_id == exit.stable_id)
    {
        if !option.hostname.is_empty() {
            return option.hostname.clone();
        }
        if !option.dns_name.is_empty() {
            return option.dns_name.clone();
        }
    }
    if !exit.dns_name.is_empty() {
        return exit.dns_name.clone();
    }
    "已选择".to_owned()
}

enum TailscaleRow {
    Info(&'static str, String),
    Name,
    Exit,
}

#[allow(clippy::too_many_arguments)]
fn tailscale_page(
    ui: &mut egui::Ui,
    p: &Palette,
    status: Option<&TailscaleStatus>,
    core_known: bool,
    core_running: bool,
    logout_confirm: Option<&TailscaleConfirm>,
    busy: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    if !core_known {
        tailscale_empty(ui, p, "正在读取核心状态", "正在连接模块。");
        return;
    }
    if !core_running {
        if busy {
            // Enabling Tailscale applies a new revision and restarts the core.
            tailscale_empty(
                ui,
                p,
                "正在重启核心…",
                "配置已写入，核心正在重新启动，请稍候。",
            );
        } else {
            tailscale_empty(
                ui,
                p,
                "核心未运行",
                "启动核心后在这里查看状态、登录和选择出口节点。",
            );
        }
        return;
    }
    let Some(status) = status else {
        tailscale_empty(ui, p, "正在读取 Tailscale 状态", "状态随核心每秒刷新。");
        return;
    };
    if status.endpoints.is_empty() {
        tailscale_empty(
            ui,
            p,
            "当前配置没有 Tailscale 端点",
            "启用后会在当前配置里加入 type: tailscale，再从这里登录。",
        );
        ui.add_space(12.0);
        if busy {
            tailscale_note(ui, p, "正在写入配置并重启核心…");
        } else if full_button(
            ui,
            p,
            "为当前配置启用 Tailscale",
            true,
            enabled,
            "tailscale-enable",
        )
        .clicked()
        {
            *action = Some(UiAction::EnableTailscale);
        }
        return;
    }
    for (index, endpoint) in status.endpoints.iter().enumerate() {
        if index > 0 {
            ui.add_space(20.0);
        }
        tailscale_endpoint_card(ui, p, endpoint);
        ui.add_space(10.0);
        if endpoint.state == "NeedsLogin" {
            if endpoint.auth_url.is_empty() {
                tailscale_note(ui, p, "正在等待 Tailscale 生成登录链接…");
            } else {
                tailscale_note(ui, p, "在浏览器中完成授权后，此设备会自动加入 tailnet。");
                ui.add_space(6.0);
                if full_button(
                    ui,
                    p,
                    "打开登录链接",
                    true,
                    enabled && !busy,
                    &format!("tailscale-login-{}", endpoint.tag),
                )
                .clicked()
                {
                    *action = Some(UiAction::OpenTailscaleLogin(endpoint.tag.clone()));
                }
            }
            ui.add_space(12.0);
        } else if endpoint.state == "NeedsMachineAuth" {
            tailscale_note(ui, p, "此设备正在等待 Tailscale 管理台批准。");
            ui.add_space(12.0);
        }

        let live = matches!(
            endpoint.state.as_str(),
            "Running" | "NeedsLogin" | "NeedsMachineAuth" | "InUseOtherUser"
        );
        let mut rows = Vec::new();
        if !endpoint.network.is_empty() {
            rows.push(TailscaleRow::Info("网络", endpoint.network.clone()));
        }
        if let Some(me) = &endpoint.me
            && !me.ips.is_empty()
        {
            rows.push(TailscaleRow::Info("本机地址", me.ips.join(", ")));
        }
        if let Some(dns) = endpoint
            .me
            .as_ref()
            .map(|me| me.dns_name.as_str())
            .filter(|dns| !dns.is_empty())
        {
            rows.push(TailscaleRow::Info("MagicDNS", dns.to_owned()));
        } else if !endpoint.magic_dns.is_empty() {
            rows.push(TailscaleRow::Info("MagicDNS", endpoint.magic_dns.clone()));
        }
        rows.push(TailscaleRow::Name);
        rows.push(TailscaleRow::Exit);
        rows.push(TailscaleRow::Info(
            "子网路由",
            if endpoint.accept_routes {
                "接受".to_owned()
            } else {
                "不接收".to_owned()
            },
        ));
        if live && endpoint.peer_count > 0 {
            rows.push(TailscaleRow::Info(
                "可见设备",
                format!("{} 台", endpoint.peer_count),
            ));
        }
        if live {
            rows.push(TailscaleRow::Info(
                "登录方式",
                if endpoint.key_auth {
                    "密钥".to_owned()
                } else {
                    "浏览器授权".to_owned()
                },
            ));
        }
        let group = list_surface(ui, p, rows.len(), 56.0);
        for (row_index, row) in rows.iter().enumerate() {
            row_divider(ui, p, group, row_index, 56.0);
            let rect = list_row_rect(group, row_index, 56.0);
            match row {
                TailscaleRow::Info(label, value) => {
                    tailscale_info_row(ui, p, rect, label, value);
                }
                TailscaleRow::Name => {
                    let value = if !endpoint.hostname.is_empty() {
                        endpoint.hostname.clone()
                    } else if let Some(me) = &endpoint.me
                        && !me.hostname.is_empty()
                    {
                        me.hostname.clone()
                    } else {
                        "未设置".to_owned()
                    };
                    let id = format!("name-{}", endpoint.tag);
                    let can_edit = enabled && !busy;
                    if tailscale_link_row(
                        ui,
                        p,
                        rect,
                        row_index,
                        rows.len(),
                        "设备名称",
                        &value,
                        &id,
                        can_edit,
                    ) {
                        *action = Some(UiAction::OpenTailscaleName(endpoint.tag.clone()));
                    }
                }
                TailscaleRow::Exit => {
                    let can_pick = endpoint.state == "Running" && enabled && !busy;
                    let value = tailscale_exit_name(endpoint);
                    if tailscale_link_row(
                        ui,
                        p,
                        rect,
                        row_index,
                        rows.len(),
                        "出口节点",
                        &value,
                        &endpoint.tag,
                        can_pick,
                    ) {
                        *action = Some(UiAction::OpenTailscaleExit(endpoint.tag.clone()));
                    }
                }
            }
        }

        if matches!(
            endpoint.state.as_str(),
            "Running" | "NeedsLogin" | "NeedsMachineAuth"
        ) {
            ui.add_space(16.0);
            section_header(ui, p, "登录");
            let armed = logout_confirm.is_some_and(|confirm| confirm.tag == endpoint.tag);
            let label = if armed {
                "再次点按确认退出"
            } else {
                "退出 Tailscale 登录"
            };
            if danger_button(ui, p, label, armed, enabled && !busy, "").clicked() {
                *action = Some(if armed {
                    UiAction::TailscaleLogout(endpoint.tag.clone())
                } else {
                    UiAction::ArmTailscaleLogout(endpoint.tag.clone())
                });
            }
            tailscale_note(ui, p, "退出后需要在浏览器重新授权。");
        }
    }
}

/// Mirrors the CLI's `normalize_tailscale_hostname`; the CLI stays the
/// authority and returns an error code if the two ever drift.
fn tailscale_hostname_valid(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

fn tailscale_name_page(
    ui: &mut egui::Ui,
    p: &Palette,
    tag: &str,
    name: &mut String,
    busy: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    tailscale_note(ui, p, &format!("端点 · {}", display_tag(tag)));
    ui.add_space(6.0);
    let rect = card(ui, p, 252.0);
    let pad = 20.0;
    let field_width = rect.width() - pad * 2.0;
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 30.0),
        egui::Align2::LEFT_CENTER,
        "设备名称",
        egui::FontId::proportional(13.0),
        p.on_page_variant,
    );
    let field = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.top() + 44.0),
        egui::vec2(field_width, 52.0),
    );
    ui.painter()
        .rect_filled(field, egui::CornerRadius::same(12), p.tone2);
    ui.put(
        field,
        egui::TextEdit::singleline(name)
            .id(egui::Id::unique("sb4a-tailscale-name"))
            .font(egui::FontId::proportional(14.0))
            .text_color(p.on_page)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 14)))
            .align(egui::Align2::LEFT_CENTER)
            .hint_text(TAILSCALE_DEFAULT_HOSTNAME)
            .desired_width(f32::INFINITY),
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 122.0),
        egui::Align2::LEFT_CENTER,
        "1–63 个字符，只用英文、数字和连字符（-）。",
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 148.0),
        egui::Align2::LEFT_CENTER,
        "保存后核心会重启；Tailscale 管理台中的设备名随之更新。",
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
    let save = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.bottom() - pad - 48.0),
        egui::vec2(field_width, 48.0),
    );
    let name_valid = tailscale_hostname_valid(name);
    if action_button(
        ui,
        p,
        save,
        "保存并重启核心",
        true,
        enabled && !busy && name_valid,
        "tailscale-name-save",
    )
    .clicked()
    {
        *action = Some(UiAction::SetTailscaleName(name.trim().to_owned()));
    }
}

fn tailscale_endpoint_card(ui: &mut egui::Ui, p: &Palette, endpoint: &TailscaleEndpoint) {
    let has_ips = endpoint.me.as_ref().is_some_and(|me| !me.ips.is_empty());
    let rect = list_surface(ui, p, 1, if has_ips { 128.0 } else { 104.0 });
    let left = rect.left() + 18.0;
    let (fill, fg) = tailscale_state_colors(p, &endpoint.state);
    let label = tailscale_state_text(&endpoint.state);
    let label_font = egui::FontId::proportional(11.0);
    let pill_width = text_width(ui, label, label_font.clone()) + 20.0;
    let pill = egui::Rect::from_min_size(
        egui::pos2(left, rect.top() + 14.0),
        egui::vec2(pill_width, 24.0),
    );
    ui.painter()
        .rect_filled(pill, egui::CornerRadius::same(12), fill);
    ui.painter().text(
        pill.center(),
        egui::Align2::CENTER_CENTER,
        label,
        label_font,
        fg,
    );
    let (tag, tag_font) = fit_text(
        ui,
        &display_tag(&endpoint.tag),
        20.0,
        14.0,
        rect.width() - 36.0,
    );
    text_semibold(
        ui.painter(),
        egui::pos2(left, rect.top() + 58.0),
        &tag,
        tag_font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let mut subtitle = endpoint.network.clone();
    if !endpoint.magic_dns.is_empty() {
        if !subtitle.is_empty() {
            subtitle.push_str(" · ");
        }
        subtitle.push_str(&endpoint.magic_dns);
    }
    if subtitle.is_empty() {
        subtitle = endpoint.hostname.clone();
    }
    if subtitle.is_empty() {
        subtitle = match endpoint.state.as_str() {
            "NeedsLogin" => "尚未加入 tailnet".to_owned(),
            "NeedsMachineAuth" => "等待管理台批准".to_owned(),
            "Starting" => "正在连接控制面".to_owned(),
            "Unavailable" => "控制面不可用".to_owned(),
            "Stopped" => "已停止".to_owned(),
            _ => String::new(),
        };
    }
    if !subtitle.is_empty() {
        let (subtitle, font) = fit_text(ui, &subtitle, 12.0, 10.0, rect.width() - 36.0);
        ui.painter().text(
            egui::pos2(left, rect.top() + 82.0),
            egui::Align2::LEFT_CENTER,
            subtitle,
            font,
            p.on_page_variant,
        );
    }
    if let Some(me) = &endpoint.me
        && !me.ips.is_empty()
    {
        let ips = me.ips.join("  ");
        let (ips, font) = fit_text(ui, &ips, 12.0, 10.0, rect.width() - 36.0);
        ui.painter().text(
            egui::pos2(left, rect.top() + 104.0),
            egui::Align2::LEFT_CENTER,
            ips,
            font,
            p.on_page_variant,
        );
    }
}

fn tailscale_info_row(ui: &egui::Ui, p: &Palette, rect: egui::Rect, label: &str, value: &str) {
    let label_font = egui::FontId::proportional(13.0);
    let label_width = text_width(ui, label, label_font.clone());
    ui.painter().text(
        egui::pos2(rect.left() + 16.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        label_font,
        p.on_page_variant,
    );
    let value_left = rect.left() + 16.0 + label_width + 12.0;
    let max_width = (rect.right() - 16.0 - value_left).max(60.0);
    let (value, font) = fit_text(ui, value, 13.0, 10.0, max_width);
    ui.painter().text(
        egui::pos2(rect.right() - 16.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        value,
        font,
        p.on_page,
    );
}

#[allow(clippy::too_many_arguments)]
fn tailscale_link_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    label: &str,
    value: &str,
    id: &str,
    enabled: bool,
) -> bool {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("tailscale-link", id)),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if enabled {
        row_press(ui, p, rect, index, rows, &response);
    }
    let label_font = egui::FontId::proportional(13.0);
    let label_width = text_width(ui, label, label_font.clone());
    ui.painter().text(
        egui::pos2(rect.left() + 16.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        label_font,
        p.on_page_variant,
    );
    let right_pad = if enabled { 36.0 } else { 16.0 };
    let value_left = rect.left() + 16.0 + label_width + 12.0;
    let max_width = (rect.right() - right_pad - value_left).max(60.0);
    let (value, font) = fit_text(ui, value, 13.0, 10.0, max_width);
    ui.painter().text(
        egui::pos2(rect.right() - right_pad, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        value,
        font,
        if enabled {
            p.on_page
        } else {
            p.on_page_variant
        },
    );
    if enabled {
        draw_chevron(
            ui.painter(),
            egui::pos2(rect.right() - 18.0, rect.center().y),
            p.on_page_variant,
        );
    }
    response.clicked()
}

#[allow(clippy::too_many_arguments)]
fn tailscale_exit_page(
    ui: &mut egui::Ui,
    p: &Palette,
    tag: &str,
    endpoint: Option<&TailscaleEndpoint>,
    core_running: bool,
    busy: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    if !core_running {
        tailscale_empty(
            ui,
            p,
            "核心未运行",
            "启动核心后才能切换 Tailscale 出口节点。",
        );
        return;
    }
    let Some(endpoint) = endpoint else {
        tailscale_empty(
            ui,
            p,
            "端点已移除",
            "当前配置里已经没有这个 Tailscale 端点。",
        );
        return;
    };
    tailscale_note(ui, p, &format!("端点 · {}", display_tag(tag)));
    ui.add_space(6.0);
    if endpoint.state != "Running" {
        tailscale_empty(
            ui,
            p,
            "需要先登录",
            "Tailscale 连接成功后才能选择出口节点。",
        );
        return;
    }
    let current = endpoint
        .exit_node
        .as_ref()
        .map(|exit| exit.stable_id.clone())
        .unwrap_or_default();
    let mut options: Vec<&TailscalePeer> = endpoint.exit_node_options.iter().collect();
    if let Some(exit) = &endpoint.exit_node
        && !exit.stable_id.is_empty()
        && !options
            .iter()
            .any(|option| option.stable_id == exit.stable_id)
    {
        options.insert(0, exit);
    }
    if options.is_empty() && current.is_empty() {
        tailscale_empty(
            ui,
            p,
            "没有可用的出口节点",
            "对端设备需要在 Tailscale 管理台开启 exit node。",
        );
        return;
    }
    let rows = options.len() + 1;
    let group = list_surface(ui, p, rows, 64.0);
    let clear = list_row_rect(group, 0, 64.0);
    if tailscale_exit_option(
        ui,
        p,
        clear,
        0,
        rows,
        "clear",
        "不使用出口节点",
        "流量直接出网",
        current.is_empty(),
        true,
        enabled && !busy,
    ) {
        *action = Some(UiAction::SetTailscaleExit {
            endpoint: endpoint.tag.clone(),
            stable_id: String::new(),
        });
    }
    for (index, option) in options.iter().enumerate() {
        let row = index + 1;
        row_divider(ui, p, group, row, 64.0);
        let rect = list_row_rect(group, row, 64.0);
        let title = if !option.hostname.is_empty() {
            option.hostname.as_str()
        } else if !option.dns_name.is_empty() {
            option.dns_name.as_str()
        } else {
            option.stable_id.as_str()
        };
        let mut subtitle = option.dns_name.clone();
        if subtitle.is_empty() {
            subtitle = option.ips.join(", ");
        }
        if !option.online {
            if !subtitle.is_empty() {
                subtitle.push_str(" · ");
            }
            subtitle.push_str("离线");
        }
        let selected = option.stable_id == current;
        let id = if option.stable_id.is_empty() {
            option.dns_name.as_str()
        } else {
            option.stable_id.as_str()
        };
        if tailscale_exit_option(
            ui,
            p,
            rect,
            row,
            rows,
            id,
            title,
            &subtitle,
            selected,
            option.online || selected,
            enabled && !busy,
        ) {
            *action = Some(UiAction::SetTailscaleExit {
                endpoint: endpoint.tag.clone(),
                stable_id: option.stable_id.clone(),
            });
        }
    }
    ui.add_space(10.0);
    tailscale_note(
        ui,
        p,
        "出口节点只在本次运行生效，重启核心后回到配置里的默认值。",
    );
}

#[allow(clippy::too_many_arguments)]
fn tailscale_exit_option(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    id: &str,
    title: &str,
    subtitle: &str,
    selected: bool,
    online: bool,
    enabled: bool,
) -> bool {
    let clickable = enabled && online && !selected;
    let response = ui.interact(
        rect,
        ui.scope_id().with(("tailscale-exit-option", id)),
        if clickable {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if clickable {
        row_press(ui, p, rect, index, rows, &response);
    }
    let right_width = 64.0;
    let max_width = (rect.width() - 32.0 - right_width).max(80.0);
    let title_color = if online && enabled {
        p.on_page
    } else {
        p.on_page_variant
    };
    let (title, title_font) = fit_text(ui, title, 15.0, 12.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + 16.0, rect.center().y - 10.0),
        &title,
        title_font,
        title_color,
        egui::Align2::LEFT_CENTER,
    );
    let (subtitle, subtitle_font) = fit_text(ui, subtitle, 11.5, 9.5, max_width);
    ui.painter().text(
        egui::pos2(rect.left() + 16.0, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        subtitle_font,
        p.on_page_variant,
    );
    let right = rect.right() - 16.0;
    if selected {
        let pill = egui::Rect::from_min_size(
            egui::pos2(right - 48.0, rect.center().y - 12.0),
            egui::vec2(48.0, 24.0),
        );
        ui.painter()
            .rect_filled(pill, egui::CornerRadius::same(12), p.ok_container);
        ui.painter().text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            "当前",
            egui::FontId::proportional(11.0),
            p.on_ok_container,
        );
    } else {
        ui.painter().circle_stroke(
            egui::pos2(right - 8.0, rect.center().y),
            8.0,
            egui::Stroke::new(1.5, p.outline),
        );
    }
    response.clicked()
}

fn draw_tailscale_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let center = rect.center();
    let radius = rect.width() * 0.32;
    let top = center + egui::vec2(0.0, -radius);
    let left = center + egui::vec2(-radius * 0.87, radius * 0.5);
    let right = center + egui::vec2(radius * 0.87, radius * 0.5);
    let stroke = egui::Stroke::new(1.4, color);
    painter.line_segment([top, left], stroke);
    painter.line_segment([left, right], stroke);
    painter.line_segment([right, top], stroke);
    for point in [top, left, right] {
        painter.circle_filled(point, 2.1, color);
    }
}

fn apps_summary_text(
    filter: Option<&AppFilter>,
    loading: bool,
    core_known: bool,
    core_running: bool,
) -> String {
    let Some(filter) = filter else {
        return if loading {
            "正在读取…".to_owned()
        } else {
            "状态读取失败".to_owned()
        };
    };
    let mut text = match filter.mode.as_str() {
        "allow" => format!("仅所选 · {} 个应用经过核心", filter.packages.len()),
        "exclude" => format!("排除所选 · {} 个应用直连", filter.packages.len()),
        _ => "关闭 · 所有应用经过核心".to_owned(),
    };
    if filter.mode != "off" && filter.applicable == Some(false) {
        text.push_str(" · 当前配置不支持");
    } else if filter.mode != "off" && core_known && !core_running {
        text.push_str(" · 核心未运行");
    }
    text
}

fn installed_restricted(installed: Option<&[InstalledApp]>, installed_error: Option<&str>) -> bool {
    installed_error.is_none()
        && installed.is_some_and(|apps| apps.len() == 1 && apps[0].package == OWN_PACKAGE)
}

#[allow(clippy::too_many_arguments)]
fn apps_page(
    ui: &mut egui::Ui,
    p: &Palette,
    installed: Option<&[InstalledApp]>,
    installed_error: Option<&str>,
    saved: Option<&AppFilter>,
    loading: bool,
    saving: bool,
    mode: &str,
    selected: &HashSet<String>,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let interactive = enabled && !saving && !loading && saved.is_some();
    let installed_loaded = installed.is_some();
    let installed_slice = installed.unwrap_or(&[]);
    let restricted = installed_restricted(installed, installed_error);
    let domestic_count = installed_slice
        .iter()
        .filter(|app| is_domestic_app(app))
        .count();
    let dirty = saved.is_some_and(|saved| {
        saved.mode != mode
            || saved.packages.len() != selected.len()
            || saved
                .packages
                .iter()
                .any(|package| !selected.contains(package))
    });
    let allow_empty = mode == "allow" && selected.is_empty();
    let allow_uninstalled = mode == "allow"
        && installed_loaded
        && installed_error.is_none()
        && !restricted
        && !selected.is_empty()
        && !selected
            .iter()
            .any(|package| installed_slice.iter().any(|app| &app.package == package));
    let can_save = interactive && saved.is_some() && !allow_empty && !allow_uninstalled;
    let preset_enabled =
        interactive && installed_error.is_none() && !restricted && domestic_count > 0;
    egui::ScrollArea::vertical()
        .id_salt("apps-root")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let modes = [
                ("off", "关闭"),
                ("allow", "仅所选"),
                ("exclude", "排除所选"),
            ];
            let mode_index = match mode {
                "allow" => 1,
                "exclude" => 2,
                _ => 0,
            };
            let mode_labels: Vec<&str> = modes.iter().map(|(_, label)| *label).collect();
            if let Some(index) =
                segmented_control(ui, p, &mode_labels, mode_index, interactive, "apps-mode")
            {
                if index != mode_index {
                    *action = Some(UiAction::SetAppsMode(modes[index].0.to_owned()));
                }
            }
            ui.add_space(6.0);
            let hint = match mode {
                "allow" => "仅所选应用经过核心；DNS 仍按配置解析；需 TUN auto_route。",
                "exclude" => "所选应用直连；DNS 仍按配置解析；需 TUN auto_route。",
                _ => "所有应用经过核心，不使用按应用分流。",
            };
            ui.label(
                egui::RichText::new(hint)
                    .size(12.0)
                    .color(p.on_page_variant),
            );
            if mode != "off" {
                if saved.and_then(|filter| filter.applicable) == Some(false) {
                    ui.add_space(8.0);
                    warn_banner(
                        ui,
                        p,
                        "当前配置没有开启 auto_route 的 TUN 入站，应用分流不会生效。",
                    );
                }
                if let Some(filter) = saved {
                    if filter.mode != "off" && !filter.packages.is_empty() {
                        let resolved = filter.resolved.unwrap_or(filter.packages.len());
                        if resolved == 0 {
                            ui.add_space(8.0);
                            warn_banner(
                                ui,
                                p,
                                "所选应用都没有匹配到 UID（未安装或不在 packages.list），分流不会按预期生效。",
                            );
                        } else if resolved < filter.packages.len() {
                            ui.add_space(8.0);
                            warn_banner(
                                ui,
                                p,
                                &format!(
                                    "有 {} 个所选应用未匹配到 UID，可能未安装。",
                                    filter.packages.len() - resolved
                                ),
                            );
                        }
                    }
                }
                if let Some(err) = installed_error {
                    ui.add_space(8.0);
                    error_banner(ui, p, err);
                }
                if restricted {
                    ui.add_space(8.0);
                    warn_banner(
                        ui,
                        p,
                        "应用列表里只有 sb4a，可能被系统限制了读取应用列表权限（HyperOS / MIUI 里是「获取应用列表」）。请在系统设置中允许后点右上角刷新。",
                    );
                }
                ui.add_space(12.0);
                let known = installed_loaded && installed_error.is_none() && !restricted;
                let mut user_selected = 0usize;
                let mut system_selected = 0usize;
                let mut stale_selected = 0usize;
                for package in selected {
                    if let Some(app) = installed_slice.iter().find(|app| &app.package == package)
                    {
                        if app.system {
                            system_selected += 1;
                        } else {
                            user_selected += 1;
                        }
                    } else if known {
                        stale_selected += 1;
                    }
                }
                let title = if selected.is_empty() {
                    "选择应用".to_owned()
                } else {
                    format!("已选应用 · {}", selected.len())
                };
                let subtitle = if selected.is_empty() {
                    if !known {
                        "点按选择应用".to_owned()
                    } else if mode == "allow" {
                        "点按选择要经过核心的应用".to_owned()
                    } else {
                        "点按选择要直连的应用".to_owned()
                    }
                } else if known {
                    let mut text = format!("用户 {user_selected} · 系统内置 {system_selected}");
                    if stale_selected > 0 {
                        text.push_str(&format!(" · 未安装 {stale_selected}"));
                    }
                    text
                } else {
                    "点按查看或修改".to_owned()
                };
                let group = list_surface(ui, p, 1, 64.0);
                let row = list_row_rect(group, 0, 64.0);
                if settings_link_row(
                    ui,
                    p,
                    row,
                    0,
                    1,
                    &title,
                    &subtitle,
                    draw_apps_glyph,
                    interactive,
                ) {
                    *action = Some(UiAction::OpenAppSelect);
                }
            }
            if mode != "off" || dirty {
                ui.add_space(16.0);
                if mode == "exclude" {
                    let (buttons, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 48.0),
                        egui::Sense::hover(),
                    );
                    let gap = 10.0;
                    let preset_width = (buttons.width() * 0.58).round();
                    let preset_rect = egui::Rect::from_min_size(
                        buttons.min,
                        egui::vec2(preset_width, buttons.height()),
                    );
                    let save_rect = egui::Rect::from_min_size(
                        egui::pos2(buttons.left() + preset_width + gap, buttons.top()),
                        egui::vec2(buttons.width() - preset_width - gap, buttons.height()),
                    );
                    let preset_label = if domestic_count > 0 {
                        format!("排除国内应用 · {domestic_count}")
                    } else {
                        "排除国内应用".to_owned()
                    };
                    if action_button(
                        ui,
                        p,
                        preset_rect,
                        &preset_label,
                        false,
                        preset_enabled,
                        "apps-domestic",
                    )
                    .clicked()
                    {
                        *action = Some(UiAction::SelectDomesticApps);
                    }
                    if action_button(
                        ui,
                        p,
                        save_rect,
                        if saving { "正在保存…" } else { "保存" },
                        true,
                        can_save,
                        "apps-save",
                    )
                    .clicked()
                    {
                        *action = Some(UiAction::SaveApps);
                    }
                } else {
                    let (save, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 48.0),
                        egui::Sense::hover(),
                    );
                    if action_button(
                        ui,
                        p,
                        save,
                        if saving { "正在保存…" } else { "保存" },
                        true,
                        can_save,
                        "apps-save",
                    )
                    .clicked()
                    {
                        *action = Some(UiAction::SaveApps);
                    }
                }
                ui.add_space(4.0);
                let (note, is_error) = if allow_empty {
                    ("仅所选至少需要选择一个应用。", true)
                } else if allow_uninstalled {
                    ("仅所选至少需要选择一个已安装的应用。", true)
                } else if mode == "off" {
                    (
                        "保存后关闭应用分流，所有应用经过核心；保存会重启正在运行的核心。",
                        false,
                    )
                } else if dirty {
                    ("有未保存的更改；保存会重启正在运行的核心。", false)
                } else {
                    (
                        "保存会重启核心；安装或卸载应用后需重新保存以刷新 UID 规则。",
                        false,
                    )
                };
                ui.label(
                    egui::RichText::new(note)
                        .size(11.0)
                        .color(if is_error { p.error } else { p.on_page_variant }),
                );
            }
            ui.add_space(24.0);
        });
}

#[allow(clippy::too_many_arguments)]
fn app_select_page(
    ui: &mut egui::Ui,
    p: &Palette,
    installed: Option<&[InstalledApp]>,
    installed_error: Option<&str>,
    saving: bool,
    mode: &str,
    selected: &mut HashSet<String>,
    query: &mut String,
    system_tab: &mut bool,
    reset_scroll: &mut bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let interactive = enabled && !saving;
    let installed_loaded = installed.is_some();
    let installed_slice = installed.unwrap_or(&[]);
    let restricted = installed_restricted(installed, installed_error);
    let domestic_count = installed_slice
        .iter()
        .filter(|app| is_domestic_app(app))
        .count();
    let mut reset = std::mem::take(reset_scroll);
    if let Some(err) = installed_error {
        error_banner(ui, p, err);
        ui.add_space(8.0);
    }
    if restricted {
        warn_banner(
            ui,
            p,
            "应用列表里只有 sb4a，可能被系统限制了读取应用列表权限（HyperOS / MIUI 里是「获取应用列表」）。请在系统设置中允许后点右上角刷新。",
        );
        ui.add_space(8.0);
    }
    let mut stale: Vec<InstalledApp> = Vec::new();
    if installed_error.is_none() && !restricted {
        let mut missing: Vec<String> = selected
            .iter()
            .filter(|package| !installed_slice.iter().any(|app| &app.package == *package))
            .cloned()
            .collect();
        missing.sort();
        stale = missing
            .into_iter()
            .map(|package| InstalledApp {
                label: package.clone(),
                search: package.to_lowercase(),
                package,
                system: false,
                stale: true,
            })
            .collect();
    }
    let all_total = installed_slice.len() + stale.len();
    if all_total == 0 {
        tailscale_empty(
            ui,
            p,
            if installed_error.is_some() {
                "无法读取应用列表"
            } else if installed_loaded {
                "没有读取到应用"
            } else {
                "正在读取应用列表…"
            },
            "应用列表来自 Android PackageManager。",
        );
        return;
    }
    let user_total = installed_slice.iter().filter(|app| !app.system).count() + stale.len();
    let system_total = installed_slice.iter().filter(|app| app.system).count();
    let scope_labels = [
        format!("用户应用 · {user_total}"),
        format!("系统内置 · {system_total}"),
    ];
    if let Some(index) = app_scope_tabs(
        ui,
        p,
        &scope_labels,
        if *system_tab { 1 } else { 0 },
        interactive,
    ) {
        let next = index == 1;
        if next != *system_tab {
            *system_tab = next;
            reset = true;
        }
    }
    ui.add_space(8.0);
    if apps_search_field(ui, p, query) {
        reset = true;
    }
    ui.add_space(8.0);
    let needle = query.trim().to_lowercase();
    let needle = needle.as_str();
    let filtered: Vec<&InstalledApp> = if *system_tab {
        installed_slice
            .iter()
            .filter(|app| app.system && (needle.is_empty() || app.search.contains(needle)))
            .collect()
    } else {
        installed_slice
            .iter()
            .filter(|app| !app.system && (needle.is_empty() || app.search.contains(needle)))
            .chain(
                stale
                    .iter()
                    .filter(|app| needle.is_empty() || app.search.contains(needle)),
            )
            .collect()
    };
    let (header, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
    let show_preset = mode == "exclude";
    let preset_label = if domestic_count > 0 {
        format!("排除国内应用 · {domestic_count}")
    } else {
        "排除国内应用".to_owned()
    };
    let chip_font = egui::FontId::proportional(12.0);
    let preset_label = if show_preset
        && text_width(ui, &preset_label, chip_font.clone()) + 32.0 > header.width() * 0.58
    {
        "排除国内应用".to_owned()
    } else {
        preset_label
    };
    let preset_width = if show_preset {
        text_width(ui, &preset_label, chip_font) + 32.0
    } else {
        0.0
    };
    let gap = 8.0;
    let left_max =
        (header.width() - preset_width - if show_preset { gap } else { 0.0 } - 8.0).max(48.0);
    let mut left = format!("已选 {}", selected.len());
    if !needle.is_empty() {
        left.push_str(&format!(" · 匹配 {}", filtered.len()));
    }
    let (left, left_font) = fit_text(ui, &left, 13.0, 10.5, left_max);
    text_semibold(
        ui.painter(),
        egui::pos2(header.left() + 4.0, header.center().y),
        &left,
        left_font,
        if selected.is_empty() {
            p.on_page_variant
        } else {
            p.on_page
        },
        egui::Align2::LEFT_CENTER,
    );
    if show_preset {
        let chip_rect = egui::Rect::from_min_size(
            egui::pos2(header.right() - preset_width, header.top()),
            egui::vec2(preset_width, header.height()),
        );
        let preset_enabled =
            interactive && installed_error.is_none() && !restricted && domestic_count > 0;
        if chip_button(
            ui,
            p,
            chip_rect,
            &preset_label,
            false,
            preset_enabled,
            "apps-domestic-picker",
        )
        .clicked()
        {
            *action = Some(UiAction::SelectDomesticApps);
        }
    }
    if filtered.is_empty() {
        let empty = if needle.is_empty() {
            "没有应用"
        } else {
            "没有匹配的应用"
        };
        let rect = list_surface(ui, p, 1, 88.0);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            empty,
            egui::FontId::proportional(14.0),
            p.on_page_variant,
        );
        return;
    }
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("apps-list")
        .auto_shrink([false, false]);
    if reset {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.show(ui, |ui| {
        let rows = filtered.len();
        let group_rect = list_surface(ui, p, rows, 64.0);
        for (index, app) in filtered.iter().enumerate() {
            let row = list_row_rect(group_rect, index, 64.0);
            if !ui.is_rect_visible(row) {
                continue;
            }
            row_divider(ui, p, group_rect, index, 64.0);
            app_row(
                ui,
                p,
                row,
                index,
                rows,
                app,
                selected.contains(&app.package),
                interactive,
                action,
            );
        }
        ui.add_space(24.0);
    });
}

fn app_scope_tabs(
    ui: &mut egui::Ui,
    p: &Palette,
    labels: &[String],
    selected: usize,
    enabled: bool,
) -> Option<usize> {
    if labels.is_empty() {
        return None;
    }
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
    let cell_width = rect.width() / labels.len() as f32;
    let target = selected.min(labels.len() - 1) as f32;
    let indicator =
        ui.ctx()
            .animate_value_with_time(egui::Id::unique("sb4a-apps-tab-indicator"), target, 0.22);
    ui.painter().rect_filled(
        egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.bottom() - 1.0),
            egui::vec2(rect.width(), 1.0),
        ),
        egui::CornerRadius::ZERO,
        p.outline_variant,
    );
    let mut clicked = None;
    for (index, label) in labels.iter().enumerate() {
        let cell = egui::Rect::from_min_size(
            egui::pos2(rect.left() + index as f32 * cell_width, rect.top()),
            egui::vec2(cell_width, rect.height()),
        );
        let response = ui.interact(
            cell,
            ui.scope_id().with(("apps-tab", index)),
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        let on = index == selected;
        let pressed = enabled && response.is_pointer_button_down_on();
        let t = ui.ctx().animate_bool_with_time(
            response.id.with("press"),
            pressed,
            if pressed { 0.09 } else { 0.2 },
        );
        if t > 0.0 {
            ui.painter().rect_filled(
                cell.shrink2(egui::vec2(4.0, 4.0)),
                egui::CornerRadius::same(12),
                with_alpha(p.on_page, (20.0 * t) as u8),
            );
        }
        let color = if !enabled {
            p.on_page_variant.gamma_multiply(0.38)
        } else if on {
            p.primary
        } else {
            p.on_page_variant
        };
        text_semibold(
            ui.painter(),
            cell.center(),
            label,
            egui::FontId::proportional(14.0),
            color,
            egui::Align2::CENTER_CENTER,
        );
        if enabled && response.clicked() {
            clicked = Some(index);
        }
    }
    let x = rect.left() + indicator * cell_width;
    ui.painter().rect_filled(
        egui::Rect::from_min_size(
            egui::pos2(x + cell_width * 0.18, rect.bottom() - 3.0),
            egui::vec2(cell_width * 0.64, 3.0),
        ),
        egui::CornerRadius::same(2),
        p.primary,
    );
    clicked
}

fn apps_search_field(ui: &mut egui::Ui, p: &Palette, query: &mut String) -> bool {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(14), p.tone2);
    let clear_width = if query.is_empty() { 0.0 } else { 48.0 };
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 14.0, rect.top()),
        egui::pos2(rect.right() - clear_width - 4.0, rect.bottom()),
    );
    let response = ui.put(
        text_rect,
        egui::TextEdit::singleline(query)
            .id(egui::Id::unique("sb4a-apps-search"))
            .font(egui::FontId::proportional(14.0))
            .text_color(p.on_page)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 14)))
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(text_rect.width()),
    );
    let mut changed = response.changed();
    if query.is_empty() && !response.has_focus() {
        ui.painter().text(
            egui::pos2(text_rect.left(), rect.center().y),
            egui::Align2::LEFT_CENTER,
            "搜索应用名或包名",
            egui::FontId::proportional(14.0),
            p.on_page_variant,
        );
    }
    if !query.is_empty() {
        let clear = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 24.0, rect.center().y),
            egui::vec2(48.0, 48.0),
        );
        let response = ui.interact(
            clear,
            ui.scope_id().with("apps-search-clear"),
            egui::Sense::click(),
        );
        let t = ui.ctx().animate_bool_with_time(
            response.id.with("press"),
            response.is_pointer_button_down_on(),
            0.09,
        );
        if t > 0.0 {
            ui.painter()
                .circle_filled(clear.center(), 20.0, mix(p.tone2, p.on_page, 0.10 * t));
        }
        draw_close(ui.painter(), clear.center(), 6.0, p.on_page_variant);
        if response.clicked() {
            query.clear();
            changed = true;
        }
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn app_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    app: &InstalledApp,
    checked: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("app-row", app.package.as_str())),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    row_press(ui, p, rect, index, rows, &response);
    let text_x = rect.left() + 16.0;
    let right_width = 64.0;
    let max_width = (rect.width() - 32.0 - right_width).max(80.0);
    let raw = if app.label.trim().is_empty() {
        app.package.as_str()
    } else {
        app.label.as_str()
    };
    let label = display_tag(raw);
    let (label, font) = fit_text(ui, &label, 15.0, 12.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &label,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let subtitle = if app.stale {
        format!("{} · 未安装或已移除", app.package)
    } else if app.system {
        format!("{} · 系统应用", app.package)
    } else {
        app.package.clone()
    };
    let (subtitle, sub_font) = fit_text(ui, &subtitle, 11.0, 9.5, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        sub_font,
        p.on_page_variant,
    );
    let center = egui::pos2(rect.right() - 16.0 - 12.0, rect.center().y);
    let box_rect = egui::Rect::from_center_size(center, egui::vec2(22.0, 22.0));
    if checked {
        ui.painter()
            .rect_filled(box_rect, egui::CornerRadius::same(6), p.primary);
        let stroke = egui::Stroke::new(2.0, p.on_primary);
        ui.painter().line_segment(
            [
                center + egui::vec2(-5.0, 0.0),
                center + egui::vec2(-1.5, 3.5),
            ],
            stroke,
        );
        ui.painter().line_segment(
            [
                center + egui::vec2(-1.5, 3.5),
                center + egui::vec2(5.0, -3.5),
            ],
            stroke,
        );
    } else {
        ui.painter().rect_stroke(
            box_rect,
            egui::CornerRadius::same(6),
            egui::Stroke::new(1.6, p.outline),
            egui::epaint::StrokeKind::Inside,
        );
    }
    if enabled && response.clicked() {
        *action = Some(UiAction::ToggleApp(app.package.clone()));
    }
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
        let rect = list_surface(ui, p, 1, 132.0);
        text_semibold(
            ui.painter(),
            egui::pos2(rect.left() + 20.0, rect.top() + 44.0),
            if loading {
                "正在读取规则集…"
            } else {
                "当前配置没有引用规则集"
            },
            egui::FontId::proportional(16.0),
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.painter().text(
            egui::pos2(rect.left() + 20.0, rect.top() + 72.0),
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
    section_header(ui, p, &format!("规则集 · {}", rulesets.len()));
    let rows = rulesets.len();
    let group = list_surface(ui, p, rows, 64.0);
    for (index, ruleset) in rulesets.iter().enumerate() {
        row_divider(ui, p, group, index, 64.0);
        let row = list_row_rect(group, index, 64.0);
        ruleset_card(ui, p, row, ruleset);
    }
}

fn ruleset_card(ui: &mut egui::Ui, p: &Palette, rect: egui::Rect, ruleset: &RulesetInfo) {
    let center = egui::pos2(rect.left() + 16.0 + 18.0, rect.center().y);
    ui.painter().circle_filled(center, 18.0, p.tone);
    draw_ruleset_glyph(
        ui.painter(),
        egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0)),
        p.on_page_variant,
    );
    let text_x = rect.left() + 16.0 + 36.0 + 12.0;
    let right_width = 64.0;
    let max_width = (rect.right() - 16.0 - right_width - text_x).max(80.0);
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
    let (subtitle, sub_font) = fit_text(ui, &subtitle, 11.0, 9.5, max_width);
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
        egui::pos2(rect.right() - 16.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        label,
        egui::FontId::proportional(11.0),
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
        egui::pos2(rect.left() + 20.0, rect.top() + 18.0),
        egui::pos2(rect.right() - 20.0, rect.bottom() - 18.0),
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
                egui::FontId::proportional(16.0),
                p.on_page,
                egui::Align2::LEFT_CENTER,
            );
            ui.add_space(14.0);
            let (block, _) = ui.allocate_exact_size(
                egui::vec2(inner.width(), 108.0),
                egui::Sense::hover(),
            );
            ui.painter()
                .rect_filled(block, egui::CornerRadius::same(GROUP_RADIUS), p.tone2);
            ui.painter().text(
                egui::pos2(block.left() + 16.0, block.top() + 18.0),
                egui::Align2::LEFT_CENTER,
                "剪贴板配置",
                egui::FontId::proportional(12.0),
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
                    .corner_radius(egui::CornerRadius::same(GROUP_RADIUS))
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
            let remaining = (inner.bottom() - ui.cursor().top()).max(0.0);
            ui.allocate_space(egui::vec2(inner.width(), remaining));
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
    ui.add_space(20.0);
    section_header(ui, p, "从文件导入");
    if let Some(error) = error {
        error_banner(ui, p, error);
        ui.add_space(12.0);
    }
    if files.is_empty() {
        if error.is_some() {
            return;
        }
        let rect = list_surface(ui, p, 1, 116.0);
        text_semibold(
            ui.painter(),
            egui::pos2(rect.left() + 20.0, rect.center().y - 12.0),
            if loading {
                "正在读取文件…"
            } else {
                "没有可导入的文件"
            },
            egui::FontId::proportional(16.0),
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.painter().text(
            egui::pos2(rect.left() + 20.0, rect.center().y + 14.0),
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
    let rows = files.len();
    let group = list_surface(ui, p, rows, 64.0);
    for (index, file) in files.iter().enumerate() {
        row_divider(ui, p, group, index, 64.0);
        let row = list_row_rect(group, index, 64.0);
        let response = ui.interact(
            row,
            ui.scope_id().with(("export-file", file.name.as_str())),
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        if enabled {
            row_press(ui, p, row, index, rows, &response);
        }
        let center = egui::pos2(row.left() + 16.0 + 18.0, row.center().y);
        ui.painter().circle_filled(center, 18.0, p.tone);
        draw_import_glyph(
            ui.painter(),
            egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0)),
            p.on_page_variant,
        );
        let text_x = row.left() + 16.0 + 36.0 + 12.0;
        let max_width = (row.right() - 16.0 - 24.0 - text_x).max(80.0);
        let name = middle_clip(ui, &file.name, max_width, 15.0);
        text_semibold(
            ui.painter(),
            egui::pos2(text_x, row.center().y - 9.0),
            &name,
            egui::FontId::proportional(15.0),
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.painter().text(
            egui::pos2(text_x, row.center().y + 11.0),
            egui::Align2::LEFT_CENTER,
            format!("{} · 点按导入", fmt_bytes(file.bytes)),
            egui::FontId::proportional(12.0),
            p.on_page_variant,
        );
        draw_chevron(
            ui.painter(),
            egui::pos2(row.right() - 18.0, row.center().y),
            p.on_page_variant,
        );
        if enabled && response.clicked() {
            *action = Some(UiAction::ImportFile(file.name.clone()));
        }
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
    let pressed = enabled && response.is_pointer_button_down_on();
    let t = ui.ctx().animate_bool_with_time(
        response.id.with("press"),
        pressed || hovered,
        if pressed { 0.09 } else { 0.2 },
    );
    let fill = if !enabled {
        p.tone2.gamma_multiply(0.6)
    } else if primary {
        mix(p.primary, p.on_primary, 0.14 * t)
    } else {
        mix(p.tone, p.on_page, 0.12 * t)
    };
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(24), fill);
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
        egui::FontId::proportional(14.0),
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
            ui.add_space(6.0);
            if let Some(err) = error {
                error_banner(ui, p, err);
                ui.add_space(12.0);
            } else if let Some(notice) = notice {
                success_banner(ui, p, notice);
                ui.add_space(12.0);
            }

            let (buttons, _) = ui
                .allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
            let gap = 10.0;
            let import_width = (buttons.width() * 0.58).round();
            let import_rect =
                egui::Rect::from_min_size(buttons.min, egui::vec2(import_width, buttons.height()));
            let export_rect = egui::Rect::from_min_size(
                egui::pos2(buttons.left() + import_width + gap, buttons.top()),
                egui::vec2(buttons.width() - import_width - gap, buttons.height()),
            );
            if action_button(
                ui,
                p,
                import_rect,
                "导入配置",
                true,
                enabled,
                "profiles-import",
            )
            .clicked()
            {
                *action = Some(UiAction::OpenImport);
            }
            if action_button(
                ui,
                p,
                export_rect,
                "导出配置",
                false,
                enabled && !profiles.is_empty(),
                "profiles-export",
            )
            .clicked()
            {
                *action = Some(UiAction::ExportConfig);
            }
            if !profiles.is_empty() {
                ui.painter().text(
                    egui::pos2(buttons.left() + import_width + gap, buttons.bottom() + 12.0),
                    egui::Align2::LEFT_CENTER,
                    "导出文件含节点密码",
                    egui::FontId::proportional(11.0),
                    p.on_page_variant,
                );
                ui.add_space(28.0);
            } else {
                ui.add_space(14.0);
            }

            if profiles.is_empty() {
                profiles_empty(ui, p, loading);
                ui.add_space(14.0);
            } else {
                section_header(ui, p, &format!("本机配置 · {}", profiles.len()));
                let rows = profiles.len();
                let group = list_surface(ui, p, rows, 72.0);
                for (index, profile) in profiles.iter().enumerate() {
                    row_divider(ui, p, group, index, 72.0);
                    let row = list_row_rect(group, index, 72.0);
                    profile_row(ui, p, row, index, rows, enabled, profile, action);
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
        let rect = list_surface(ui, p, 1, 132.0);
        text_semibold(
            ui.painter(),
            egui::pos2(rect.left() + 20.0, rect.top() + 44.0),
            if loading {
                "正在读取订阅…"
            } else {
                "还没有订阅"
            },
            egui::FontId::proportional(16.0),
            p.on_page,
            egui::Align2::LEFT_CENTER,
        );
        ui.painter().text(
            egui::pos2(rect.left() + 20.0, rect.top() + 72.0),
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
        ui.add_space(12.0);
    }
    section_header(ui, p, &format!("订阅源 · {}", subscriptions.len()));
    let rows = subscriptions.len();
    let group = list_surface(ui, p, rows, 72.0);
    for (index, sub) in subscriptions.iter().enumerate() {
        row_divider(ui, p, group, index, 72.0);
        let row = list_row_rect(group, index, 72.0);
        subscription_row(ui, p, row, index, rows, sub, enabled, action);
    }
}

fn subscription_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    sub: &Subscription,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("sub-row", sub.name.as_str())),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if enabled {
        row_press(ui, p, rect, index, rows, &response);
    }
    let center = egui::pos2(rect.left() + 16.0 + 18.0, rect.center().y);
    ui.painter().circle_filled(center, 18.0, p.tone);
    draw_link_glyph(
        ui.painter(),
        egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0)),
        p.on_page_variant,
    );
    let text_x = rect.left() + 16.0 + 36.0 + 12.0;
    let right_space = if sub.active { 52.0 + 10.0 } else { 0.0 };
    let max_width = (rect.right() - 16.0 - 24.0 - right_space - text_x).max(80.0);
    let (name, font) = fit_text(ui, &display_tag(&sub.name), 15.0, 12.0, max_width);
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
    let (subtitle, sub_font) = fit_text(ui, &subtitle, 12.0, 10.0, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        sub_font,
        color,
    );
    if sub.active {
        let pill = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 16.0 - 24.0 - 52.0, rect.center().y - 12.0),
            egui::vec2(52.0, 24.0),
        );
        ui.painter()
            .rect_filled(pill, egui::CornerRadius::same(12), p.ok_container);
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
        egui::pos2(rect.right() - 18.0, rect.center().y),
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
    let (header, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 104.0),
        egui::Sense::hover(),
    );
    let max_width = header.width() - 64.0;
    let (name, font) = fit_text(ui, &display_tag(&sub.name), 24.0, 16.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(header.left(), header.top() + 34.0),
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
        13.0,
        10.0,
        header.width(),
    );
    ui.painter().text(
        egui::pos2(header.left(), header.top() + 66.0),
        egui::Align2::LEFT_CENTER,
        meta,
        meta_font,
        p.on_page_variant,
    );
    if sub.active {
        let pill = egui::Rect::from_min_size(
            egui::pos2(header.right() - 52.0, header.top() + 22.0),
            egui::vec2(52.0, 24.0),
        );
        ui.painter()
            .rect_filled(pill, egui::CornerRadius::same(12), p.ok_container);
        ui.painter().text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            "当前",
            egui::FontId::proportional(11.0),
            p.on_ok_container,
        );
    }
    ui.add_space(4.0);

    const ROW: f32 = 52.0;
    let info = list_surface(ui, p, 4, ROW);
    let rows = [
        ("节点", format!("{}", sub.nodes)),
        ("更新", updated_ago(sub.updated_at)),
        ("流量", sub_traffic(sub.userinfo.as_ref())),
        ("到期", sub_expiry(sub.userinfo.as_ref())),
    ];
    for (index, (label, value)) in rows.into_iter().enumerate() {
        row_divider(ui, p, info, index, ROW);
        let row = list_row_rect(info, index, ROW);
        ui.painter().text(
            egui::pos2(row.left() + 16.0, row.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(14.0),
            p.on_page_variant,
        );
        let (value, font) = fit_text(
            ui,
            &value,
            14.0,
            11.0,
            (row.width() - 32.0 - 64.0).max(80.0),
        );
        ui.painter().text(
            egui::pos2(row.right() - 16.0, row.center().y),
            egui::Align2::RIGHT_CENTER,
            value,
            font,
            p.on_page,
        );
    }
    ui.add_space(16.0);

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
    if danger_button(
        ui,
        p,
        delete_label,
        confirm_remove,
        enabled && !updating,
        "sub-remove",
    )
    .clicked()
    {
        *action = Some(if confirm_remove {
            UiAction::RemoveSub(sub.name.clone())
        } else {
            UiAction::ConfirmRemoveSub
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
    let rect = card(ui, p, 316.0);
    let pad = 20.0;
    let field_width = rect.width() - pad * 2.0;
    fn sub_text_edit<'a>(
        text: &'a mut String,
        hint: &'a str,
        color: egui::Color32,
    ) -> egui::TextEdit<'a> {
        egui::TextEdit::singleline(text)
            .font(egui::FontId::proportional(14.0))
            .text_color(color)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 14)))
            .align(egui::Align2::LEFT_CENTER)
            .hint_text(hint)
            .desired_width(f32::INFINITY)
    }
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 30.0),
        egui::Align2::LEFT_CENTER,
        "订阅名称",
        egui::FontId::proportional(13.0),
        p.on_page_variant,
    );
    let name_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.top() + 44.0),
        egui::vec2(field_width, 52.0),
    );
    ui.painter()
        .rect_filled(name_rect, egui::CornerRadius::same(12), p.tone2);
    ui.put(name_rect, sub_text_edit(name, "例如：我的机场", p.on_page));
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 120.0),
        egui::Align2::LEFT_CENTER,
        "订阅链接",
        egui::FontId::proportional(13.0),
        p.on_page_variant,
    );
    let url_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.top() + 134.0),
        egui::vec2(field_width, 52.0),
    );
    ui.painter()
        .rect_filled(url_rect, egui::CornerRadius::same(12), p.tone2);
    ui.put(
        url_rect,
        sub_text_edit(url, "https://example.com/sub?token=…", p.on_page),
    );
    ui.painter().text(
        egui::pos2(rect.left() + pad, rect.top() + 214.0),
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

fn danger_button(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    armed: bool,
    enabled: bool,
    _id: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 48.0),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let pressed = enabled && response.is_pointer_button_down_on();
    let t = ui.ctx().animate_bool_with_time(
        response.id.with("press"),
        pressed,
        if pressed { 0.09 } else { 0.2 },
    );
    // Destructive actions are filled at rest; the first tap turns the tonal
    // container into a solid error fill for the confirmation state.
    let (fill, ink) = if armed {
        (p.error, p.on_error)
    } else {
        (p.error_container, p.on_error_container)
    };
    let fill = if enabled {
        mix(fill, ink, 0.08 * t)
    } else {
        p.tone2.gamma_multiply(0.6)
    };
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(24), fill);
    text_semibold(
        ui.painter(),
        rect.center(),
        label,
        egui::FontId::proportional(14.0),
        if enabled {
            ink
        } else {
            p.error.gamma_multiply(0.38)
        },
        egui::Align2::CENTER_CENTER,
    );
    response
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
    expanded: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.0);
            if let Some(err) = error {
                error_banner(ui, p, err);
                ui.add_space(12.0);
            }
            if !nodes.is_empty() && delays.is_empty() && !testing {
                if full_button(ui, p, "开始测速", false, enabled, "nodes-test").clicked() {
                    *action = Some(UiAction::TestNodes);
                }
                ui.add_space(12.0);
            }
            if !groups.is_empty() {
                let has_toggle = groups.len() > 3;
                let title = format!("代理组 · {}", groups.len());
                if has_toggle {
                    section_header_toggle(ui, p, &title, expanded, action);
                } else {
                    section_header(ui, p, &title);
                }
                let shown = if expanded {
                    groups.len()
                } else {
                    groups.len().min(3)
                };
                let rows = shown;
                let group_rect = list_surface(ui, p, rows, 72.0);
                for (index, group) in groups.iter().take(shown).enumerate() {
                    row_divider(ui, p, group_rect, index, 72.0);
                    let row = list_row_rect(group_rect, index, 72.0);
                    group_row(ui, p, row, index, rows, group, action);
                }
                ui.add_space(16.0);
            }
            if nodes.is_empty() {
                nodes_empty(ui, p, loading);
                ui.add_space(14.0);
            } else {
                section_header_note(
                    ui,
                    p,
                    &format!("节点 · {}", nodes.len()),
                    "切换节点请点按代理组",
                );
                let rows = nodes.len();
                let group_rect = list_surface(ui, p, rows, 64.0);
                for (index, node) in nodes.iter().enumerate() {
                    let row = list_row_rect(group_rect, index, 64.0);
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    row_divider(ui, p, group_rect, index, 64.0);
                    node_row(ui, p, row, node, delays.get(&node.tag).copied(), testing);
                }
            }
            ui.add_space(24.0);
        });
}

fn group_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    group: &Group,
    action: &mut Option<UiAction>,
) {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("group-row", group.tag.as_str())),
        egui::Sense::click(),
    );
    row_press(ui, p, rect, index, rows, &response);
    let center = egui::pos2(rect.left() + 16.0 + 18.0, rect.center().y);
    ui.painter().circle_filled(center, 18.0, p.tone);
    draw_group_glyph(
        ui.painter(),
        egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0)),
        p.on_page_variant,
    );
    let text_x = rect.left() + 16.0 + 36.0 + 12.0;
    let max_width = (rect.width() - (text_x - rect.left()) - 16.0 - 24.0).max(80.0);
    let (tag, font) = fit_text(ui, &display_tag(&group.tag), 15.0, 12.0, max_width);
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
    let (subtitle, sub_font) = fit_text(ui, &subtitle, 12.0, 10.0, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        sub_font,
        p.on_page_variant,
    );
    draw_chevron(
        ui.painter(),
        egui::pos2(rect.right() - 18.0, rect.center().y),
        p.on_page_variant,
    );
    if response.clicked() {
        *action = Some(UiAction::OpenGroup(group.tag.clone()));
    }
}

#[allow(clippy::too_many_arguments)]
fn group_page(
    ui: &mut egui::Ui,
    p: &Palette,
    group: &Group,
    nodes: &[Node],
    search_index: &HashMap<String, String>,
    delays: &HashMap<String, Option<u64>>,
    delay_at: Option<Instant>,
    error: Option<&str>,
    testing: bool,
    enabled: bool,
    query: &mut String,
    sort_delay: &mut bool,
    reset_scroll: &mut bool,
    action: &mut Option<UiAction>,
) {
    ui.add_space(6.0);
    if let Some(err) = error {
        error_banner(ui, p, err);
        ui.add_space(12.0);
    }
    group_header(ui, p, group, delays.get(&group.now).copied());
    ui.add_space(8.0);
    if group.all.is_empty() {
        group_empty(ui, p);
        ui.add_space(14.0);
        return;
    }

    let by_tag: HashMap<&str, &Node> = nodes.iter().map(|node| (node.tag.as_str(), node)).collect();
    let dense = group.all.len() > 8;
    let mut reset = std::mem::take(reset_scroll);
    if dense {
        if group_search_field(ui, p, query) {
            reset = true;
        }
        ui.add_space(8.0);
    }
    let needle = query.trim().to_lowercase();
    let mut members: Vec<&String> = group
        .all
        .iter()
        .filter(|member| member_matches(search_index, member, &needle))
        .collect();
    let age = delay_at.map(|at| at.elapsed());
    if group_controls_row(
        ui,
        p,
        &members,
        delays,
        age,
        dense,
        testing,
        enabled && !nodes.is_empty(),
        sort_delay,
        action,
    ) {
        reset = true;
    }
    if dense && *sort_delay {
        members.sort_by_cached_key(|member| match delays.get(member.as_str()) {
            Some(Some(ms)) => (0u8, *ms),
            Some(None) => (1u8, 0),
            None => (2u8, 0),
        });
        // The active node stays reachable even if its latency is bad.
        if let Some(pos) = members
            .iter()
            .position(|member| member.as_str() == group.now)
        {
            let current = members.remove(pos);
            members.insert(0, current);
        }
    }
    if group.selectable && !testing {
        let fastest = members
            .iter()
            .filter_map(|member| {
                let node = *by_tag.get(member.as_str())?;
                match delays.get(node.tag.as_str()) {
                    Some(Some(ms)) => Some((*ms, node.tag.as_str())),
                    _ => None,
                }
            })
            .min_by_key(|(ms, _)| *ms);
        if let Some((ms, tag)) = fastest {
            let current = group.now.as_str() == tag;
            let filtered = !needle.is_empty();
            let label = match (current, filtered) {
                (true, true) => format!("筛选内已是最快 · {ms} ms"),
                (true, false) => format!("当前已是最快 · {ms} ms"),
                (false, true) => format!("筛选内最快 · {ms} ms"),
                (false, false) => format!("选择最快 · {ms} ms"),
            };
            if full_button(ui, p, &label, false, enabled && !current, "group-fastest").clicked() {
                *action = Some(UiAction::SelectNode {
                    group: group.tag.clone(),
                    tag: tag.to_owned(),
                });
            }
            ui.add_space(10.0);
        }
    }
    let title = if dense {
        format!("成员 · {}/{}", members.len(), group.all.len())
    } else {
        format!("成员 · {}", group.all.len())
    };
    section_header(ui, p, &title);
    if members.is_empty() {
        group_filter_empty(ui, p);
        ui.add_space(14.0);
        return;
    }
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(("group-members", group.tag.as_str()))
        .auto_shrink([false, false]);
    if reset {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.show(ui, |ui| {
        let rows = members.len();
        let group_rect = list_surface(ui, p, rows, 64.0);
        for (index, member) in members.iter().enumerate() {
            let row = list_row_rect(group_rect, index, 64.0);
            if !ui.is_rect_visible(row) {
                continue;
            }
            let node = by_tag.get(member.as_str()).copied();
            let concrete = node.is_some();
            let meta = node
                .map(|node| format!("{} · {}:{}", node.kind, node.server, node.port))
                .unwrap_or_else(|| "代理组".to_owned());
            row_divider(ui, p, group_rect, index, 64.0);
            member_row(
                ui,
                p,
                row,
                index,
                rows,
                group,
                member,
                &meta,
                concrete,
                delays.get(member.as_str()).copied(),
                group.now == **member,
                testing,
                enabled,
                action,
            );
        }
        ui.add_space(24.0);
    });
}

fn node_search_index(nodes: &[Node], groups: &[Group]) -> HashMap<String, String> {
    let mut index = HashMap::new();
    for node in nodes {
        index.insert(
            node.tag.clone(),
            format!(
                "{} {} {} {}",
                display_tag(&node.tag).to_lowercase(),
                node.kind.to_lowercase(),
                node.server.to_lowercase(),
                node.port
            ),
        );
    }
    for group in groups {
        for member in &group.all {
            index
                .entry(member.clone())
                .or_insert_with(|| display_tag(member).to_lowercase());
        }
    }
    index
}

fn member_matches(index: &HashMap<String, String>, member: &str, needle: &str) -> bool {
    needle.is_empty() || index.get(member).is_some_and(|key| key.contains(needle))
}

fn group_search_field(ui: &mut egui::Ui, p: &Palette, query: &mut String) -> bool {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(14), p.tone2);
    let clear_width = if query.is_empty() { 0.0 } else { 48.0 };
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 14.0, rect.top()),
        egui::pos2(rect.right() - clear_width - 4.0, rect.bottom()),
    );
    let response = ui.put(
        text_rect,
        egui::TextEdit::singleline(query)
            .id(egui::Id::unique("sb4a-group-search"))
            .font(egui::FontId::proportional(14.0))
            .text_color(p.on_page)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 14)))
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(text_rect.width()),
    );
    let mut changed = response.changed();
    if query.is_empty() && !response.has_focus() {
        ui.painter().text(
            egui::pos2(text_rect.left(), rect.center().y),
            egui::Align2::LEFT_CENTER,
            "搜索节点名、服务器或类型",
            egui::FontId::proportional(14.0),
            p.on_page_variant,
        );
    }
    if !query.is_empty() {
        let clear = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 24.0, rect.center().y),
            egui::vec2(48.0, 48.0),
        );
        let response = ui.interact(
            clear,
            ui.scope_id().with("group-search-clear"),
            egui::Sense::click(),
        );
        let t = ui.ctx().animate_bool_with_time(
            response.id.with("press"),
            response.is_pointer_button_down_on(),
            0.09,
        );
        if t > 0.0 {
            ui.painter()
                .circle_filled(clear.center(), 20.0, mix(p.tone2, p.on_page, 0.10 * t));
        }
        draw_close(ui.painter(), clear.center(), 6.0, p.on_page_variant);
        if response.clicked() {
            query.clear();
            changed = true;
        }
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn group_controls_row(
    ui: &mut egui::Ui,
    p: &Palette,
    members: &[&String],
    delays: &HashMap<String, Option<u64>>,
    age: Option<Duration>,
    dense: bool,
    testing: bool,
    enabled: bool,
    sort_delay: &mut bool,
    action: &mut Option<UiAction>,
) -> bool {
    let (row, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
    let measured = members
        .iter()
        .filter(|member| delays.contains_key(member.as_str()))
        .count();
    let timeouts = members
        .iter()
        .filter(|member| matches!(delays.get(member.as_str()), Some(None)))
        .count();
    let note = if testing {
        "正在测速…".to_owned()
    } else {
        let mut note = format!("已测 {measured}/{}", members.len());
        if timeouts > 0 {
            note.push_str(&format!(" · 超时 {timeouts}"));
        }
        if let Some(age) = age {
            if age.as_secs() < 60 {
                note.push_str(" · 刚刚");
            } else {
                note.push_str(&format!(" · {} 分前", age.as_secs() / 60));
            }
        }
        note
    };
    let chip_gap = 8.0;
    let sort_width = if dense { 84.0 } else { 0.0 };
    let test_width = 72.0;
    let sort_rect = egui::Rect::from_min_size(
        egui::pos2(row.right() - sort_width, row.top()),
        egui::vec2(sort_width, 48.0),
    );
    let test_rect = egui::Rect::from_min_size(
        egui::pos2(sort_rect.left() - chip_gap - test_width, row.top()),
        egui::vec2(test_width, 48.0),
    );
    let note_right = test_rect.left() - chip_gap;
    let (note, font) = fit_text(
        ui,
        &note,
        12.0,
        10.0,
        (note_right - row.left() - 4.0).max(48.0),
    );
    ui.painter().text(
        egui::pos2(row.left() + 2.0, row.center().y),
        egui::Align2::LEFT_CENTER,
        note,
        font,
        p.on_page_variant,
    );

    let mut sort_changed = false;
    if dense {
        let active = *sort_delay && measured > 0;
        let response = chip_button(
            ui,
            p,
            sort_rect,
            "按延迟",
            active,
            enabled && measured > 0,
            "group-sort-delay",
        );
        if active {
            draw_down_arrow(
                ui.painter(),
                egui::pos2(sort_rect.right() - 17.0, sort_rect.center().y),
                p.on_page,
            );
        }
        if response.clicked() {
            *sort_delay = !*sort_delay;
            ui.ctx().memory_mut(|mem| mem.stop_text_input());
            sort_changed = true;
        }
    }
    if testing {
        chip_button(ui, p, test_rect, "测速中…", false, false, "group-test");
    } else {
        let label = if measured == 0 {
            "测速全部"
        } else {
            "重测"
        };
        if chip_button(ui, p, test_rect, label, false, enabled, "group-test").clicked() {
            *action = Some(UiAction::TestNodes);
        }
    }
    sort_changed
}

fn chip_button(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    label: &str,
    active: bool,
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
    let pressed = enabled && response.is_pointer_button_down_on();
    let t = ui
        .ctx()
        .animate_bool_with_time(response.id.with("press"), pressed, 0.09);
    let base = if !enabled {
        p.tone2.gamma_multiply(0.6)
    } else if active {
        p.tone
    } else {
        p.tone2
    };
    let fill = if enabled {
        mix(base, p.on_page, 0.10 * t)
    } else {
        base
    };
    let pill = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 32.0));
    ui.painter()
        .rect_filled(pill, egui::CornerRadius::same(16), fill);
    let ink = if !enabled {
        p.on_page_variant.gamma_multiply(0.38)
    } else if active {
        p.on_page
    } else {
        p.on_page_variant
    };
    ui.painter().text(
        pill.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.0),
        ink,
    );
    response
}

fn draw_down_arrow(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.5, color);
    let tip = egui::pos2(center.x, center.y + 4.0);
    painter.line_segment([egui::pos2(center.x, center.y - 4.0), tip], stroke);
    painter.line_segment([egui::pos2(center.x - 3.5, center.y + 0.5), tip], stroke);
    painter.line_segment([egui::pos2(center.x + 3.5, center.y + 0.5), tip], stroke);
}

fn draw_close(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.6, color);
    painter.line_segment(
        [
            center + egui::vec2(-radius, -radius),
            center + egui::vec2(radius, radius),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center + egui::vec2(-radius, radius),
            center + egui::vec2(radius, -radius),
        ],
        stroke,
    );
}

fn group_filter_empty(ui: &mut egui::Ui, p: &Palette) {
    let rect = list_surface(ui, p, 1, 88.0);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "没有匹配的节点",
        egui::FontId::proportional(14.0),
        p.on_page_variant,
    );
}

fn group_empty(ui: &mut egui::Ui, p: &Palette) {
    let rect = list_surface(ui, p, 1, 132.0);
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + 20.0, rect.top() + 44.0),
        "这个组没有成员",
        egui::FontId::proportional(16.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 20.0, rect.top() + 72.0),
        egui::Align2::LEFT_CENTER,
        "检查配置里的 selector / urltest",
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
}

fn group_header(ui: &mut egui::Ui, p: &Palette, group: &Group, current_delay: Option<Option<u64>>) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 84.0), egui::Sense::hover());
    let max_width = rect.width();
    let (tag, font) = fit_text(ui, &display_tag(&group.tag), 22.0, 15.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left(), rect.top() + 28.0),
        &tag,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let mut subtitle = if group.selectable {
        "手动选择".to_owned()
    } else {
        "自动选择，只读".to_owned()
    };
    if !group.now.is_empty() {
        subtitle.push_str(&format!(" · 当前：{}", display_tag(&group.now)));
    }
    match current_delay {
        Some(Some(ms)) => subtitle.push_str(&format!(" · {ms} ms")),
        Some(None) => subtitle.push_str(" · 超时"),
        None => {}
    }
    let (subtitle, sub_font) = fit_text(ui, &subtitle, 13.0, 10.0, max_width);
    ui.painter().text(
        egui::pos2(rect.left(), rect.top() + 58.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        sub_font,
        p.on_page_variant,
    );
}

#[allow(clippy::too_many_arguments)]
fn member_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    group: &Group,
    member: &str,
    meta: &str,
    concrete: bool,
    delay: Option<Option<u64>>,
    current: bool,
    testing: bool,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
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
    if clickable {
        row_press(ui, p, rect, index, rows, &response);
    }
    let right_width = 88.0;
    let text_x = rect.left() + 16.0;
    let max_width = (rect.width() - 32.0 - right_width).max(80.0);
    let (label, font) = fit_text(ui, &display_tag(member), 15.0, 12.0, max_width);
    text_semibold(
        ui.painter(),
        egui::pos2(text_x, rect.center().y - 10.0),
        &label,
        font,
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    let (meta, meta_font) = fit_text(ui, meta, 11.0, 9.5, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        meta,
        meta_font,
        p.on_page_variant,
    );
    let right = rect.right() - 16.0;
    let (delay, color) = delay_label(p, delay, testing);
    if current {
        ui.painter().text(
            egui::pos2(right, rect.center().y - 9.0),
            egui::Align2::RIGHT_CENTER,
            &delay,
            font_for(&delay, 14.0),
            color,
        );
        let pill = egui::Rect::from_min_size(
            egui::pos2(right - 52.0, rect.center().y + 1.0),
            egui::vec2(52.0, 24.0),
        );
        ui.painter()
            .rect_filled(pill, egui::CornerRadius::same(12), p.ok_container);
        ui.painter().text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            "当前",
            egui::FontId::proportional(11.0),
            p.on_ok_container,
        );
    } else {
        let two_lines = group.selectable && clickable;
        if concrete {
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
                &delay,
                font_for(&delay, 14.0),
                color,
            );
        }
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

fn delay_label(p: &Palette, delay: Option<Option<u64>>, testing: bool) -> (String, egui::Color32) {
    match delay {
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
    let rect = list_surface(ui, p, 1, 132.0);
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + 20.0, rect.top() + 44.0),
        if loading {
            "正在读取节点…"
        } else {
            "当前配置没有可测速的节点"
        },
        egui::FontId::proportional(16.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 20.0, rect.top() + 72.0),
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
    rect: egui::Rect,
    node: &Node,
    delay: Option<Option<u64>>,
    testing: bool,
) {
    let text_x = rect.left() + 16.0;
    let right_width = 84.0;
    let max_width = (rect.width() - 32.0 - right_width).max(80.0);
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
    let (meta, meta_font) = fit_text(ui, &meta, 11.0, 9.5, max_width);
    ui.painter().text(
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        meta,
        meta_font,
        p.on_page_variant,
    );
    let (label, color) = delay_label(p, delay, testing);
    ui.painter().text(
        egui::pos2(rect.right() - 16.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        &label,
        font_for(&label, 14.0),
        color,
    );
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
    let rect = list_surface(ui, p, 1, 132.0);
    text_semibold(
        ui.painter(),
        egui::pos2(rect.left() + 20.0, rect.top() + 44.0),
        if loading {
            "正在读取配置…"
        } else {
            "还没有配置"
        },
        egui::FontId::proportional(16.0),
        p.on_page,
        egui::Align2::LEFT_CENTER,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 20.0, rect.top() + 72.0),
        egui::Align2::LEFT_CENTER,
        if loading {
            "稍候即可看到本机的配置列表"
        } else {
            "从剪贴板或 Download/sb4a 导入第一份配置"
        },
        egui::FontId::proportional(12.0),
        p.on_page_variant,
    );
}

fn profile_row(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    index: usize,
    rows: usize,
    enabled: bool,
    profile: &Profile,
    action: &mut Option<UiAction>,
) {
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
    if clickable {
        row_press(ui, p, rect, index, rows, &response);
    }
    let center = egui::pos2(rect.left() + 16.0 + 18.0, rect.center().y);
    ui.painter().circle_filled(center, 18.0, p.tone);
    let glyph_color = if profile.active {
        p.primary
    } else if enabled {
        p.on_page_variant
    } else {
        p.on_page_variant.gamma_multiply(0.38)
    };
    draw_profile_glyph(
        ui.painter(),
        egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0)),
        glyph_color,
    );
    let text_x = rect.left() + 16.0 + 36.0 + 12.0;
    let pill_width = if profile.active { 52.0 } else { 36.0 };
    let max_width = (rect.right() - 16.0 - pill_width - 12.0 - text_x).max(60.0);
    let (name, font) = fit_text(ui, &display_tag(&profile.name), 15.0, 12.0, max_width);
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
        egui::pos2(text_x, rect.center().y + 11.0),
        egui::Align2::LEFT_CENTER,
        if profile.active {
            "正在使用"
        } else {
            "点按切换"
        },
        egui::FontId::proportional(12.0),
        if enabled || profile.active {
            p.on_page_variant
        } else {
            p.on_page_variant.gamma_multiply(0.38)
        },
    );
    let pill_rect = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 16.0 - pill_width, rect.center().y - 12.0),
        egui::vec2(pill_width, 24.0),
    );
    if profile.active {
        ui.painter()
            .rect_filled(pill_rect, egui::CornerRadius::same(12), p.ok_container);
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

fn segmented_control(
    ui: &mut egui::Ui,
    p: &Palette,
    labels: &[&str],
    selected: usize,
    enabled: bool,
    id_salt: &str,
) -> Option<usize> {
    if labels.is_empty() {
        return None;
    }
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(24), p.tone);
    let inner = rect.shrink(4.0);
    let cell_width = inner.width() / labels.len() as f32;
    let target = selected.min(labels.len() - 1) as f32;
    let indicator = ui.ctx().animate_value_with_time(
        ui.scope_id().with(("sb4a-segment-indicator", id_salt)),
        target,
        0.22,
    );
    let fill = egui::Rect::from_min_size(
        egui::pos2(inner.left() + indicator * cell_width, inner.top()),
        egui::vec2(cell_width, inner.height()),
    );
    ui.painter()
        .rect_filled(fill, egui::CornerRadius::same(20), p.ok_container);
    let mut clicked = None;
    for (index, label) in labels.iter().enumerate() {
        let cell = egui::Rect::from_min_size(
            egui::pos2(inner.left() + index as f32 * cell_width, inner.top()),
            egui::vec2(cell_width, inner.height()),
        );
        let response = ui.interact(
            egui::Rect::from_min_max(
                egui::pos2(cell.left(), rect.top()),
                egui::pos2(cell.right(), rect.bottom()),
            ),
            ui.scope_id().with(("segment", id_salt, index)),
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        let on = index == selected;
        let pressed = enabled && response.is_pointer_button_down_on();
        let t = ui.ctx().animate_bool_with_time(
            response.id.with("press"),
            pressed,
            if pressed { 0.09 } else { 0.2 },
        );
        if t > 0.0 {
            ui.painter().rect_filled(
                cell,
                egui::CornerRadius::same(20),
                with_alpha(p.on_page, (20.0 * t) as u8),
            );
        }
        let color = if !enabled {
            p.on_page_variant.gamma_multiply(0.38)
        } else if on {
            p.on_ok_container
        } else {
            p.on_page_variant
        };
        text_semibold(
            ui.painter(),
            cell.center(),
            label,
            egui::FontId::proportional(14.0),
            color,
            egui::Align2::CENTER_CENTER,
        );
        if enabled && response.clicked() {
            clicked = Some(index);
        }
    }
    clicked
}

fn manage_segments(
    ui: &mut egui::Ui,
    p: &Palette,
    selected: ManageSection,
    enabled: bool,
    action: &mut Option<UiAction>,
) {
    let tabs = [
        ManageSection::Profiles,
        ManageSection::Subscriptions,
        ManageSection::Nodes,
    ];
    let labels: Vec<&str> = tabs.iter().map(|item| item.title()).collect();
    let current = tabs.iter().position(|item| *item == selected).unwrap_or(0);
    if let Some(index) = segmented_control(ui, p, &labels, current, enabled, "manage-sections") {
        *action = Some(UiAction::Section(tabs[index]));
    }
}

fn navigation_bar(
    ui: &mut egui::Ui,
    p: &Palette,
    tab: Tab,
    left_extra: f32,
    right_extra: f32,
    safe_bottom: f32,
    action: &mut Option<UiAction>,
) {
    let panel = ui.max_rect();
    let bar = egui::Rect::from_min_max(
        egui::pos2(panel.left(), panel.bottom() - safe_bottom - NAV_HEIGHT),
        egui::pos2(panel.right(), panel.bottom() - safe_bottom),
    );
    ui.painter()
        .rect_filled(bar, egui::CornerRadius::ZERO, p.card);
    let content = egui::Rect::from_min_max(
        egui::pos2(bar.left() + left_extra, bar.top()),
        egui::pos2(bar.right() - right_extra, bar.bottom()),
    );
    let tabs = [Tab::Dashboard, Tab::Profiles, Tab::Settings];
    let cell_width = content.width() / tabs.len() as f32;
    let target = match tab {
        Tab::Dashboard => 0.0,
        Tab::Profiles => 1.0,
        Tab::Settings => 2.0,
    };
    let indicator =
        ui.ctx()
            .animate_value_with_time(egui::Id::unique("sb4a-nav-indicator"), target, 0.25);
    let pill = egui::Rect::from_center_size(
        egui::pos2(
            content.left() + (indicator + 0.5) * cell_width,
            bar.top() + 24.0,
        ),
        egui::vec2(64.0, 32.0),
    );
    ui.painter()
        .rect_filled(pill, egui::CornerRadius::same(16), p.ok_container);
    for (index, item) in tabs.into_iter().enumerate() {
        let cell = egui::Rect::from_min_size(
            egui::pos2(content.left() + index as f32 * cell_width, content.top()),
            egui::vec2(cell_width, content.height()),
        );
        let response = ui.interact(
            cell,
            ui.scope_id().with(("nav-tab", index)),
            egui::Sense::click(),
        );
        let selected = item == tab;
        let icon_center = egui::pos2(cell.center().x, bar.top() + 24.0);
        let pressed = response.is_pointer_button_down_on();
        let t = ui.ctx().animate_bool_with_time(
            response.id.with("press"),
            pressed,
            if pressed { 0.09 } else { 0.2 },
        );
        if t > 0.0 {
            ui.painter().rect_filled(
                egui::Rect::from_center_size(icon_center, egui::vec2(64.0, 32.0)),
                egui::CornerRadius::same(16),
                with_alpha(p.on_page, (18.0 * t) as u8),
            );
        }
        let color = if selected {
            p.on_ok_container
        } else {
            p.on_page_variant
        };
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
            egui::pos2(cell.center().x, bar.top() + 56.0),
            egui::Align2::CENTER_CENTER,
            item.title(),
            egui::FontId::proportional(12.0),
            if selected {
                p.on_page
            } else {
                p.on_page_variant
            },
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

fn draw_apps_glyph(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let size = rect.width() * 0.34;
    let gap = rect.width() * 0.14;
    let total = size * 2.0 + gap;
    let origin = egui::pos2(rect.center().x - total / 2.0, rect.center().y - total / 2.0);
    let stroke = egui::Stroke::new(1.4, color);
    for row in 0..2 {
        for column in 0..2 {
            let min = egui::pos2(
                origin.x + column as f32 * (size + gap),
                origin.y + row as f32 * (size + gap),
            );
            let cell = egui::Rect::from_min_size(min, egui::vec2(size, size));
            painter.rect_stroke(
                cell,
                egui::CornerRadius::same(2),
                stroke,
                egui::epaint::StrokeKind::Inside,
            );
        }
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

#[derive(Clone)]
struct TailscaleConfirm {
    tag: String,
    state: String,
    auth_url: String,
}

#[derive(Clone, Deserialize, Default)]
struct TailscaleStatus {
    #[serde(default)]
    endpoints: Vec<TailscaleEndpoint>,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TailscaleEndpoint {
    #[serde(default)]
    tag: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    auth_url: String,
    #[serde(default)]
    network: String,
    #[serde(default)]
    magic_dns: String,
    #[serde(default, rename = "self")]
    me: Option<TailscalePeer>,
    #[serde(default)]
    exit_node: Option<TailscalePeer>,
    #[serde(default)]
    exit_node_options: Vec<TailscalePeer>,
    #[serde(default)]
    key_auth: bool,
    #[serde(default)]
    accept_routes: bool,
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    peer_count: u32,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TailscalePeer {
    #[serde(default)]
    stable_id: String,
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    dns_name: String,
    #[serde(default)]
    ips: Vec<String>,
    #[serde(default)]
    online: bool,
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

struct StatusExtras {
    autostart: bool,
    night: Option<bool>,
    core_mem: Option<CoreMem>,
    tailscale: Option<TailscaleStatus>,
}

fn parse_status(stdout: &str) -> Result<(Envelope, StatusExtras), String> {
    let (status_part, rest) = stdout
        .split_once("__SB4A_AUTOSTART__")
        .unwrap_or((stdout, ""));
    let (autostart_part, rest) = rest.split_once("__SB4A_CORE_MEM__").unwrap_or((rest, ""));
    let (mem_part, rest) = rest.split_once("__SB4A_NIGHT__").unwrap_or((rest, ""));
    let (night_part, tailscale_part) = rest.split_once("__SB4A_TAILSCALE__").unwrap_or((rest, ""));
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
    let tailscale = serde_json::from_str::<TailscaleStatus>(tailscale_part.trim()).ok();
    Ok((
        envelope,
        StatusExtras {
            autostart,
            night,
            core_mem,
            tailscale,
        },
    ))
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
        "apps_invalid" => "应用分流设置无效",
        "share_disabled" => "热点共享未开启",
        "share_not_running" => "核心未运行，无法重新应用共享",
        "dns_routing_failed" => "系统 DNS 接管失败，域名解析可能被投毒",
        "tailscale_not_found" => "当前配置没有这个 Tailscale 端点",
        "tailscale_not_running" => "核心未运行，无法操作 Tailscale",
        "tailscale_action_failed" => "Tailscale 操作失败",
        "tailscale_timeout" => "Tailscale 没有响应",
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

fn tailscale_error_text(message: &str) -> String {
    match message {
        "tailscale_not_running" => "核心未运行，无法操作 Tailscale".to_owned(),
        "tailscale_not_found" => "当前配置没有这个 Tailscale 端点".to_owned(),
        "tailscale_timeout" => "Tailscale 没有响应，请稍后重试".to_owned(),
        "tailscale_hostname_invalid" => "设备名称只能用英文、数字和连字符，1–63 个字符".to_owned(),
        "tailscale_action_failed" => "Tailscale 操作失败，请查看日志".to_owned(),
        "config_missing" => "还没有配置".to_owned(),
        "root_required" => "需要 root 权限：请在 APatch 中允许本应用".to_owned(),
        "module_busy" => "模块正忙，请稍后再试".to_owned(),
        _ => unknown_error_text(message, "Tailscale 操作失败"),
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
