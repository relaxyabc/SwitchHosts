use crate::model::{self, Scheme, Store, SYSTEM_ID};
use crate::{hosts, net, AppWindow, SchemeRowData};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, VecModel};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const PLACEHOLDER: &str = "在此输入 Hosts 规则，例如：\n127.0.0.1 example.com";
const MAX_IMPORT_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Clone)]
enum Pending {
    None,
    Rename(String),
    DeleteForever(String),
    EmptyTrash,
    ImportUrl,
    Options,
}

struct Ctx {
    store: Store,
    store_path: PathBuf,
    data_dir: PathBuf,
    hosts_path: PathBuf,
    system_content: String,
    needs_apply: bool,
    pending: Pending,
    auto_save_pending: bool,
    toast_seq: i32,
}

impl Ctx {
    fn selected_id(&self) -> String {
        self.store
            .settings
            .selected_id
            .clone()
            .unwrap_or_else(|| SYSTEM_ID.to_string())
    }
}

pub fn run() -> Result<(), String> {
    let data_dir = hosts::data_dir();
    fs::create_dir_all(&data_dir)
        .map_err(|e| format!("无法创建数据目录 {}：{e}", data_dir.display()))?;
    let store_path = data_dir.join("switches.json");
    let hosts_file = hosts::hosts_path();

    let store_existed = store_path.exists();
    let mut store = Store::load(&store_path);
    let (system_content, system_err) = match hosts::read_hosts(&hosts_file) {
        Ok(content) => (content, None),
        Err(err) => (String::new(), Some(err)),
    };

    if !store_existed {
        if let Some(managed) = hosts::extract_managed(&system_content) {
            let mut scheme = Scheme::new("现有 Hosts 规则", managed);
            scheme.enabled = true;
            store.schemes.push(scheme);
        }
        store.settings.selected_id = Some(SYSTEM_ID.to_string());
        store.sanitize();
        let _ = store.save_atomic(&store_path);
    } else {
        store.sanitize();
    }

    let ui = AppWindow::new().map_err(|e| format!("无法初始化界面：{e}"))?;
    let platform_text = format!(
        "{} {} · Rust + Slint",
        if cfg!(windows) {
            "Windows"
        } else {
            std::env::consts::OS
        },
        std::env::consts::ARCH
    );

    let needs_apply = compute_needs_apply_parts(&system_content, &store);
    let ctx = Ctx {
        store,
        store_path,
        data_dir,
        hosts_path: hosts_file,
        system_content,
        needs_apply,
        pending: Pending::None,
        auto_save_pending: false,
        toast_seq: 0,
    };
    let state = Arc::new(Mutex::new(ctx));

    wire_callbacks(&ui, &state);

    {
        let close_state = state.clone();
        ui.window().on_close_requested(move || {
            if let Ok(mut guard) = close_state.lock() {
                flush_store(&mut guard);
            }
            let _ = slint::quit_event_loop();
            CloseRequestResponse::HideWindow
        });
    }

    {
        let mut guard = state.lock().unwrap();
        let cx = &mut *guard;
        ui.set_app_version(APP_VERSION.into());
        ui.set_platform_text(platform_text.into());
        ui.set_data_dir_text(cx.data_dir.to_string_lossy().to_string().into());
        ui.set_hosts_path_text(cx.hosts_path.to_string_lossy().to_string().into());
        sync_all(cx, &ui);
        if let Some(err) = system_err {
            toast(cx, &ui, &err, "error");
        }
    }

    ui.run().map_err(|e| format!("界面运行失败：{e}"))?;

    if let Ok(mut guard) = state.lock() {
        flush_store(&mut guard);
    }
    Ok(())
}

fn wire_callbacks(ui: &AppWindow, state: &Arc<Mutex<Ctx>>) {
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_select_scheme(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_select(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_toggle_scheme(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_toggle(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_new_scheme(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                let name = cx.store.next_new_name();
                let scheme = Scheme::new(name, "");
                let id = scheme.id.clone();
                cx.store.schemes.push(scheme);
                cx.store.settings.selected_id = Some(id.clone());
                cx.needs_apply = compute_needs_apply(cx);
                let _ = save_store(cx);
                sync_all(cx, &ui);
                open_rename_dialog(cx, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_rename_scheme(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                open_rename_dialog(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_duplicate_scheme(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_duplicate(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_trash_scheme(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_trash(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_export_scheme(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_export(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_refresh_scheme(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                let id_str = id.to_string();
                if id_str == SYSTEM_ID {
                    do_reload_system(cx, &ui);
                } else if let Some(scheme) = cx.store.find_scheme(&id_str) {
                    if let Some(url) = scheme.source_url.clone() {
                        let name = scheme.name.clone();
                        toast(cx, &ui, &format!("正在更新「{name}」…"), "info");
                        spawn_remote_refresh(state.clone(), &ui, id_str, url, name);
                    }
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_restore_scheme(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_restore(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_delete_forever(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                request_delete_forever(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_empty_trash(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                request_empty_trash(&mut guard, &ui);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_toggle_trash_expanded(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                cx.store.settings.trash_expanded = !cx.store.settings.trash_expanded;
                let _ = save_store(cx);
                ui.set_trash_expanded(cx.store.settings.trash_expanded);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_editor_edited(move |text| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_editor_edited(&mut guard, &ui, &text);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_auto_save(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                if cx.auto_save_pending {
                    let result = save_store(cx);
                    cx.auto_save_pending = false;
                    match result {
                        Ok(()) => auto_apply_edited_scheme(cx, &ui),
                        Err(e) => {
                            sync_status(cx, &ui);
                            toast(cx, &ui, &format!("自动保存失败：{e}"), "error");
                        }
                    }
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_apply_now(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                let selected = cx.selected_id();
                match apply_enabled(cx) {
                    Ok(()) => {
                        let _ = save_store(cx);
                        sync_header(cx, &ui);
                        if selected == SYSTEM_ID {
                            sync_editor(cx, &ui);
                        } else {
                            sync_status(cx, &ui);
                        }
                        toast(cx, &ui, "已应用到系统 Hosts", "success");
                    }
                    Err(e) => {
                        cx.needs_apply = compute_needs_apply(cx);
                        sync_header(cx, &ui);
                        if selected == SYSTEM_ID {
                            sync_editor(cx, &ui);
                        } else {
                            sync_status(cx, &ui);
                        }
                        toast(cx, &ui, &format!("应用失败：{e}"), "error");
                    }
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_refresh_current(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                let selected = cx.selected_id();
                if selected == SYSTEM_ID {
                    do_reload_system(cx, &ui);
                } else if let Some(scheme) = cx.store.find_scheme(&selected) {
                    if let Some(url) = scheme.source_url.clone() {
                        let name = scheme.name.clone();
                        toast(cx, &ui, &format!("正在更新「{name}」…"), "info");
                        spawn_remote_refresh(state.clone(), &ui, selected, url, name);
                    }
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_edit_current(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                let selected = cx.selected_id();
                if cx.store.find_scheme(&selected).is_some() {
                    open_rename_dialog(cx, &ui, &selected);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_app_command(move |cmd| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                match cmd.as_str() {
                    "about" => open_about_dialog(cx, &ui),
                    "export" => {
                        let id = cx.selected_id();
                        do_export(cx, &ui, &id);
                    }
                    "import" => do_import(cx, &ui),
                    "import-url" => open_url_dialog(cx, &ui),
                    "options" => open_options_dialog(cx, &ui),
                    "exit" => {
                        flush_store(cx);
                        let _ = slint::quit_event_loop();
                    }
                    _ => {}
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_dialog_confirm(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                handle_dialog_confirm(&mut guard, &state, &ui);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_dialog_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                close_dialog(&mut guard, &ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_open_scheme_menu(move |id, trashed, is_system, has_url, x, y| {
            if let Some(ui) = weak.upgrade() {
                let height: f32 = if trashed || is_system {
                    123.0
                } else if has_url {
                    191.0
                } else {
                    157.0
                };
                let size = ui.window().size();
                let scale = ui.window().scale_factor();
                let width = size.width as f32 / scale;
                let height_px = size.height as f32 / scale;
                let max_x = (width - 196.0 - 6.0).max(4.0);
                let max_y = (height_px - height - 6.0).max(4.0);
                ui.set_ctx_id(id);
                ui.set_ctx_trash(trashed);
                ui.set_ctx_system(is_system);
                ui.set_ctx_has_url(has_url);
                ui.set_ctx_x(x.clamp(4.0, max_x));
                ui.set_ctx_y(y.clamp(4.0, max_y));
                ui.set_ctx_open(true);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_context_command(move |cmd, id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                let cmd = cmd.to_string();
                let id = id.to_string();
                match cmd.as_str() {
                    "rename" => open_rename_dialog(cx, &ui, &id),
                    "duplicate" => do_duplicate(cx, &ui, &id),
                    "export" => do_export(cx, &ui, &id),
                    "reload" => do_reload_system(cx, &ui),
                    "trash" => do_trash(cx, &ui, &id),
                    "restore" => do_restore(cx, &ui, &id),
                    "delete-forever" => request_delete_forever(cx, &ui, &id),
                    "refresh-url" => {
                        if let Some(scheme) = cx.store.find_scheme(&id) {
                            if let Some(url) = scheme.source_url.clone() {
                                let name = scheme.name.clone();
                                toast(cx, &ui, &format!("正在更新「{name}」…"), "info");
                                spawn_remote_refresh(state.clone(), &ui, id, url, name);
                            }
                        }
                    }
                    _ => {}
                }
            }
        });
    }
}

// ---------------- persistence / models ----------------

fn save_store(cx: &Ctx) -> Result<(), String> {
    cx.store.save_atomic(&cx.store_path)
}

fn flush_store(cx: &mut Ctx) {
    if let Err(e) = save_store(cx) {
        eprintln!("保存配置失败：{e}");
    }
    cx.auto_save_pending = false;
}

fn scheme_row(scheme: &Scheme, trashed: bool) -> SchemeRowData {
    SchemeRowData {
        id: scheme.id.clone().into(),
        name: scheme.name.clone().into(),
        enabled: scheme.enabled && !trashed,
        is_system: false,
        trashed,
        has_url: scheme.source_url.is_some() && !trashed,
    }
}

fn sync_sidebar(cx: &Ctx, ui: &AppWindow) {
    let mut schemes: Vec<SchemeRowData> = Vec::with_capacity(cx.store.schemes.len() + 1);
    schemes.push(SchemeRowData {
        id: SYSTEM_ID.into(),
        name: "系统 Hosts".into(),
        enabled: false,
        is_system: true,
        trashed: false,
        has_url: false,
    });
    schemes.extend(cx.store.schemes.iter().map(|s| scheme_row(s, false)));
    ui.set_schemes(ModelRc::new(VecModel::from(schemes)));
    let trash: Vec<SchemeRowData> = cx
        .store
        .trash
        .iter()
        .map(|s| scheme_row(s, true))
        .collect();
    ui.set_trash_items(ModelRc::new(VecModel::from(trash)));
    ui.set_trash_expanded(cx.store.settings.trash_expanded);
    ui.set_trash_count_text(cx.store.trash.len().to_string().into());
    ui.set_selected_id(cx.selected_id().into());
}

fn sync_header(cx: &Ctx, ui: &AppWindow) {
    let selected = cx.selected_id();
    if let Some(scheme) = cx.store.find_scheme(&selected).cloned() {
        ui.set_current_title(scheme.name.into());
        ui.set_current_badge(if scheme.enabled { "已启用" } else { "未启用" }.into());
        ui.set_current_badge_tone(if scheme.enabled { "green" } else { "gray" }.into());
        ui.set_current_readonly(false);
        ui.set_current_is_system(false);
        ui.set_current_is_trash(false);
        ui.set_current_has_url(scheme.source_url.is_some());
        ui.set_placeholder_text(
            if scheme.content.is_empty() {
                PLACEHOLDER
            } else {
                ""
            }
            .into(),
        );
    } else if let Some(scheme) = cx.store.find_trash(&selected).cloned() {
        ui.set_current_title(scheme.name.into());
        ui.set_current_badge("回收站".into());
        ui.set_current_badge_tone("gray".into());
        ui.set_current_readonly(true);
        ui.set_current_is_system(false);
        ui.set_current_is_trash(true);
        ui.set_current_has_url(false);
        ui.set_placeholder_text(
            if scheme.content.is_empty() {
                "此方案内容为空"
            } else {
                ""
            }
            .into(),
        );
    } else {
        ui.set_current_title("系统 Hosts".into());
        ui.set_current_badge("只读".into());
        ui.set_current_badge_tone("gray".into());
        ui.set_current_readonly(true);
        ui.set_current_is_system(true);
        ui.set_current_is_trash(false);
        ui.set_current_has_url(false);
        ui.set_placeholder_text(
            if cx.system_content.is_empty() {
                "系统 Hosts 文件为空或无法读取"
            } else {
                ""
            }
            .into(),
        );
    }
    let window_title = format!("{} - SwitchHosts", ui.get_current_title());
    ui.set_window_title(window_title.into());
}

fn current_text(cx: &Ctx) -> String {
    let selected = cx.selected_id();
    if let Some(scheme) = cx.store.find_scheme(&selected) {
        return scheme.content.clone();
    }
    if let Some(scheme) = cx.store.find_trash(&selected) {
        return scheme.content.clone();
    }
    cx.system_content.clone()
}

fn human_size(bytes: usize) -> String {
    if bytes < 1000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.2} kB", bytes as f64 / 1000.0)
    } else {
        format!("{:.2} MB", bytes as f64 / 1_000_000.0)
    }
}

fn editor_meta(text: &str) -> (String, String, String, f32) {
    let line_total = text.split('\n').count().max(1);
    let line_numbers = (1..=line_total)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let count_text = format!("{line_total} 行");
    let size_text = human_size(text.len());
    let digits = line_total.to_string().len().max(2) as f32;
    let gutter = (digits * 8.0 + 24.0).max(44.0);
    (line_numbers, count_text, size_text, gutter)
}

fn apply_editor_meta(ui: &AppWindow, text: &str) {
    let (numbers, count, size, gutter) = editor_meta(text);
    ui.set_line_numbers(numbers.into());
    ui.set_line_count_text(count.into());
    ui.set_byte_size_text(size.into());
    ui.set_gutter_width(gutter);
}

fn compute_status(cx: &Ctx) -> String {
    let selected = cx.selected_id();
    if selected == SYSTEM_ID {
        return if cx.needs_apply {
            "只读 · 有未应用的更改".into()
        } else {
            "只读".into()
        };
    }
    if let Some(scheme) = cx.store.find_scheme(&selected) {
        if cx.auto_save_pending {
            return "正在保存…".into();
        }
        if scheme.enabled && cx.needs_apply {
            return "已启用 · 有未应用的更改".into();
        }
        return if scheme.enabled {
            "已启用 · 已自动保存".into()
        } else {
            "未启用 · 已自动保存".into()
        };
    }
    "只读".into()
}

fn sync_status(cx: &Ctx, ui: &AppWindow) {
    ui.set_needs_apply(cx.needs_apply);
    ui.set_status_text(compute_status(cx).into());
    ui.set_auto_save_pending(cx.auto_save_pending);
}

fn sync_editor(cx: &Ctx, ui: &AppWindow) {
    let text = current_text(cx);
    ui.set_editor_text(text.clone().into());
    apply_editor_meta(ui, &text);
    sync_status(cx, ui);
}

fn sync_all(cx: &Ctx, ui: &AppWindow) {
    sync_sidebar(cx, ui);
    sync_header(cx, ui);
    sync_editor(cx, ui);
}

fn toast(cx: &mut Ctx, ui: &AppWindow, text: &str, kind: &str) {
    cx.toast_seq = cx.toast_seq.wrapping_add(1);
    ui.set_toast_text(text.into());
    ui.set_toast_kind(kind.into());
    ui.set_toast_seq(cx.toast_seq);
}

// ---------------- applying hosts ----------------

fn compute_needs_apply_parts(system_content: &str, store: &Store) -> bool {
    let desired = hosts::merge_hosts(system_content, &store.enabled_contents());
    hosts::comparable_hosts(&desired) != hosts::comparable_hosts(system_content)
}

fn compute_needs_apply(cx: &Ctx) -> bool {
    compute_needs_apply_parts(&cx.system_content, &cx.store)
}

fn apply_enabled(cx: &mut Ctx) -> Result<(), String> {
    let current = hosts::read_hosts(&cx.hosts_path)?;
    cx.system_content = current.clone();
    let desired = hosts::merge_hosts(&current, &cx.store.enabled_contents());
    if hosts::comparable_hosts(&desired) == hosts::comparable_hosts(&current) {
        cx.needs_apply = false;
        return Ok(());
    }
    hosts::write_hosts(&cx.hosts_path, &cx.data_dir, &desired)?;
    cx.system_content = desired;
    cx.needs_apply = false;
    if cx.store.settings.auto_backup {
        if let Err(e) =
            hosts::create_backup(&cx.data_dir, &current, cx.store.settings.max_backups)
        {
            eprintln!("备份系统 Hosts 失败：{e}");
        }
    }
    Ok(())
}

fn apply_edited_scheme_if_needed(cx: &mut Ctx) -> Result<bool, String> {
    let selected = cx.selected_id();
    let should_apply = cx.needs_apply
        && cx
            .store
            .find_scheme(&selected)
            .is_some_and(|scheme| scheme.enabled);
    if !should_apply {
        return Ok(false);
    }
    apply_enabled(cx)?;
    let _ = save_store(cx);
    Ok(true)
}

fn auto_apply_edited_scheme(cx: &mut Ctx, ui: &AppWindow) {
    match apply_edited_scheme_if_needed(cx) {
        Ok(true) => {
            sync_status(cx, ui);
            toast(cx, ui, "已自动应用到系统 Hosts", "success");
        }
        Ok(false) => sync_status(cx, ui),
        Err(e) => {
            cx.needs_apply = compute_needs_apply(cx);
            sync_status(cx, ui);
            toast(cx, ui, &format!("应用失败：{e}"), "error");
        }
    }
}

// ---------------- scheme actions ----------------

fn do_select(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let target = if id == SYSTEM_ID
        || cx.store.find_scheme(id).is_some()
        || cx.store.find_trash(id).is_some()
    {
        id.to_string()
    } else {
        SYSTEM_ID.to_string()
    };
    let current = cx.selected_id();
    if target == current && target != SYSTEM_ID {
        return;
    }
    if cx.auto_save_pending {
        let _ = save_store(cx);
        cx.auto_save_pending = false;
        auto_apply_edited_scheme(cx, ui);
    }
    let mut read_err = None;
    if target == SYSTEM_ID {
        match hosts::read_hosts(&cx.hosts_path) {
            Ok(content) => {
                cx.system_content = content;
                cx.needs_apply = compute_needs_apply(cx);
            }
            Err(e) => read_err = Some(e),
        }
    }
    cx.store.settings.selected_id = Some(target);
    let _ = save_store(cx);
    sync_all(cx, ui);
    if let Some(e) = read_err {
        toast(cx, ui, &e, "error");
    }
}

fn do_toggle(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let Some((name, old_enabled)) = cx
        .store
        .find_scheme(id)
        .map(|s| (s.name.clone(), s.enabled))
    else {
        return;
    };
    let new_enabled = !old_enabled;
    if let Some(scheme) = cx.store.find_scheme_mut(id) {
        scheme.enabled = new_enabled;
        scheme.updated_at = model::now_secs();
    }
    match apply_enabled(cx) {
        Ok(()) => {
            let _ = save_store(cx);
            let selected = cx.selected_id();
            sync_sidebar(cx, ui);
            sync_header(cx, ui);
            if selected == SYSTEM_ID {
                sync_editor(cx, ui);
            } else {
                sync_status(cx, ui);
            }
            let message = if new_enabled {
                format!("已启用「{name}」")
            } else {
                format!("已停用「{name}」")
            };
            toast(cx, ui, &message, "success");
        }
        Err(e) => {
            if let Some(scheme) = cx.store.find_scheme_mut(id) {
                scheme.enabled = old_enabled;
            }
            cx.needs_apply = compute_needs_apply(cx);
            let selected = cx.selected_id();
            sync_sidebar(cx, ui);
            sync_header(cx, ui);
            if selected == SYSTEM_ID {
                sync_editor(cx, ui);
            } else {
                sync_status(cx, ui);
            }
            let message = format!(
                "{}失败：{e}",
                if new_enabled { "启用" } else { "停用" }
            );
            toast(cx, ui, &message, "error");
        }
    }
}

fn do_trash(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let Some(pos) = cx.store.schemes.iter().position(|s| s.id == id) else {
        return;
    };
    let old_selected = cx.store.settings.selected_id.clone();
    let mut scheme = cx.store.schemes.remove(pos);
    let name = scheme.name.clone();
    let was_enabled = scheme.enabled;
    scheme.enabled = false;
    scheme.updated_at = model::now_secs();
    cx.store.trash.push(scheme.clone());
    if old_selected.as_deref() == Some(id) {
        cx.store.settings.selected_id = Some(SYSTEM_ID.to_string());
    }
    let result = if was_enabled {
        apply_enabled(cx)
    } else {
        cx.needs_apply = compute_needs_apply(cx);
        Ok(())
    };
    match result {
        Ok(()) => {
            let _ = save_store(cx);
            sync_all(cx, ui);
            toast(cx, ui, &format!("已将「{name}」移到回收站"), "success");
        }
        Err(e) => {
            cx.store.trash.pop();
            let mut restored = scheme;
            restored.enabled = was_enabled;
            cx.store.schemes.insert(pos, restored);
            cx.store.settings.selected_id = old_selected;
            cx.needs_apply = compute_needs_apply(cx);
            sync_all(cx, ui);
            toast(cx, ui, &format!("无法移到回收站：{e}"), "error");
        }
    }
}

fn do_restore(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let Some(pos) = cx.store.trash.iter().position(|s| s.id == id) else {
        return;
    };
    let mut scheme = cx.store.trash.remove(pos);
    scheme.name = cx.store.unique_name(&scheme.name, None);
    scheme.enabled = false;
    scheme.updated_at = model::now_secs();
    let name = scheme.name.clone();
    let new_id = scheme.id.clone();
    cx.store.schemes.push(scheme);
    cx.store.settings.selected_id = Some(new_id);
    cx.needs_apply = compute_needs_apply(cx);
    let _ = save_store(cx);
    sync_all(cx, ui);
    toast(cx, ui, &format!("已恢复「{name}」"), "success");
}

fn do_duplicate(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    if id == SYSTEM_ID {
        let name = cx.store.unique_name("系统 Hosts 副本", None);
        let scheme = Scheme::new(name.clone(), cx.system_content.clone());
        let new_id = scheme.id.clone();
        cx.store.schemes.push(scheme);
        cx.store.settings.selected_id = Some(new_id);
        cx.needs_apply = compute_needs_apply(cx);
        let _ = save_store(cx);
        sync_all(cx, ui);
        toast(cx, ui, &format!("已另存为「{name}」"), "success");
        return;
    }
    let Some(source) = cx.store.find_scheme(id).cloned() else {
        return;
    };
    let base = format!("{} 副本", source.name);
    let name = cx.store.unique_name(&base, None);
    let mut scheme = Scheme::new(name.clone(), source.content);
    scheme.source_url = source.source_url;
    let new_id = scheme.id.clone();
    cx.store.schemes.push(scheme);
    cx.store.settings.selected_id = Some(new_id);
    cx.needs_apply = compute_needs_apply(cx);
    let _ = save_store(cx);
    sync_all(cx, ui);
    toast(cx, ui, &format!("已复制为「{name}」"), "success");
}

fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        "hosts".into()
    } else {
        trimmed.chars().take(80).collect()
    }
}

fn do_export(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let (content, name) = if id == SYSTEM_ID {
        (cx.system_content.clone(), "system-hosts".to_string())
    } else if let Some(scheme) = cx.store.find_scheme(id) {
        (scheme.content.clone(), scheme.name.clone())
    } else if let Some(scheme) = cx.store.find_trash(id) {
        (scheme.content.clone(), scheme.name.clone())
    } else {
        return;
    };
    let file_name = format!("{}.hosts", sanitize_file_name(&name));
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Hosts 文件", &["txt", "hosts"])
        .set_file_name(file_name.as_str())
        .set_title("导出方案")
        .save_file()
    else {
        return;
    };
    match fs::write(&path, content.as_bytes()) {
        Ok(()) => {
            let label = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string());
            toast(cx, ui, &format!("已导出「{label}」"), "success");
        }
        Err(e) => toast(cx, ui, &format!("导出失败：{e}"), "error"),
    }
}

fn do_import(cx: &mut Ctx, ui: &AppWindow) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Hosts 文件", &["txt", "hosts"])
        .add_filter("所有文件", &["*"])
        .set_title("导入 Hosts 方案")
        .pick_file()
    else {
        return;
    };
    let read_result: Result<String, String> = (|| {
        let meta = fs::metadata(&path).map_err(|e| format!("无法读取文件：{e}"))?;
        if meta.len() > MAX_IMPORT_BYTES {
            return Err("文件超过 5 MB 限制".into());
        }
        let bytes = fs::read(&path).map_err(|e| format!("无法读取文件：{e}"))?;
        let text = hosts::normalize_newlines(&hosts::decode_hosts_bytes(&bytes));
        let text = text.trim_start_matches('\u{feff}').to_string();
        if text.contains('\0') {
            return Err("不是有效的文本文件".into());
        }
        Ok(text)
    })();
    match read_result {
        Ok(text) => {
            let base = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "导入的方案".to_string());
            let name = cx.store.unique_name(&base, None);
            let scheme = Scheme::new(name.clone(), text);
            let id = scheme.id.clone();
            cx.store.schemes.push(scheme);
            cx.store.settings.selected_id = Some(id);
            cx.needs_apply = compute_needs_apply(cx);
            let _ = save_store(cx);
            sync_all(cx, ui);
            toast(cx, ui, &format!("已导入「{name}」"), "success");
        }
        Err(e) => toast(cx, ui, &format!("导入失败：{e}"), "error"),
    }
}

fn do_reload_system(cx: &mut Ctx, ui: &AppWindow) {
    let selected = cx.selected_id();
    match hosts::read_hosts(&cx.hosts_path) {
        Ok(content) => {
            cx.system_content = content;
            cx.needs_apply = compute_needs_apply(cx);
            sync_header(cx, ui);
            if selected == SYSTEM_ID {
                sync_editor(cx, ui);
            } else {
                sync_status(cx, ui);
            }
            toast(cx, ui, "已重新加载系统 Hosts", "success");
        }
        Err(e) => toast(cx, ui, &e, "error"),
    }
}

fn do_editor_edited(cx: &mut Ctx, ui: &AppWindow, text: &str) {
    let selected = cx.selected_id();
    if selected == SYSTEM_ID {
        return;
    }
    let normalized = hosts::normalize_newlines(text);
    let changed = match cx.store.find_scheme_mut(&selected) {
        Some(scheme) => {
            if scheme.content == normalized {
                false
            } else {
                scheme.content = normalized.clone();
                scheme.updated_at = model::now_secs();
                true
            }
        }
        None => return,
    };
    if !changed {
        return;
    }
    cx.auto_save_pending = true;
    cx.needs_apply = compute_needs_apply(cx);
    apply_editor_meta(ui, &normalized);
    sync_status(cx, ui);
}

fn request_delete_forever(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let Some(scheme) = cx.store.find_trash(id).cloned() else {
        return;
    };
    if cx.store.settings.confirm_delete {
        let message = format!("确定要彻底删除「{}」吗？\n此操作无法恢复。", scheme.name);
        reset_dialog_fields(
            ui,
            "confirm",
            "彻底删除方案",
            &message,
            "删除",
            "取消",
            true,
            430.0,
            190.0,
        );
        cx.pending = Pending::DeleteForever(id.to_string());
    } else {
        execute_delete_forever(cx, ui, id);
    }
}

fn execute_delete_forever(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let Some(pos) = cx.store.trash.iter().position(|s| s.id == id) else {
        return;
    };
    let scheme = cx.store.trash.remove(pos);
    if cx.selected_id() == id {
        cx.store.settings.selected_id = Some(SYSTEM_ID.to_string());
    }
    let _ = save_store(cx);
    sync_all(cx, ui);
    toast(cx, ui, &format!("已彻底删除「{}」", scheme.name), "success");
}

fn request_empty_trash(cx: &mut Ctx, ui: &AppWindow) {
    let count = cx.store.trash.len();
    if count == 0 {
        return;
    }
    if cx.store.settings.confirm_delete {
        let message = format!("确定要清空回收站中的 {count} 个方案吗？\n此操作无法恢复。");
        reset_dialog_fields(
            ui,
            "confirm",
            "清空回收站",
            &message,
            "清空",
            "取消",
            true,
            430.0,
            190.0,
        );
        cx.pending = Pending::EmptyTrash;
    } else {
        execute_empty_trash(cx, ui);
    }
}

fn execute_empty_trash(cx: &mut Ctx, ui: &AppWindow) {
    if cx.store.trash.is_empty() {
        return;
    }
    let selected = cx.selected_id();
    let selected_was_trash = cx.store.trash.iter().any(|s| s.id == selected);
    cx.store.trash.clear();
    if selected_was_trash {
        cx.store.settings.selected_id = Some(SYSTEM_ID.to_string());
    }
    let _ = save_store(cx);
    sync_all(cx, ui);
    toast(cx, ui, "回收站已清空", "success");
}

// ---------------- dialogs ----------------

fn reset_dialog_fields(
    ui: &AppWindow,
    kind: &str,
    title: &str,
    message: &str,
    confirm: &str,
    cancel: &str,
    danger: bool,
    width: f32,
    height: f32,
) {
    ui.set_dialog_kind(kind.into());
    ui.set_dialog_title(title.into());
    ui.set_dialog_message(message.into());
    ui.set_dialog_input("".into());
    ui.set_dialog_input2("".into());
    ui.set_dialog_confirm_text(confirm.into());
    ui.set_dialog_cancel_text(cancel.into());
    ui.set_dialog_danger(danger);
    ui.set_dialog_width(width);
    ui.set_dialog_height(height);
}

fn close_dialog(cx: &mut Ctx, ui: &AppWindow) {
    cx.pending = Pending::None;
    ui.set_dialog_kind("".into());
}

fn open_rename_dialog(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let Some(scheme) = cx.store.find_scheme(id) else {
        return;
    };
    reset_dialog_fields(
        ui,
        "rename",
        "重命名方案",
        "",
        "保存",
        "取消",
        false,
        420.0,
        182.0,
    );
    ui.set_dialog_input(scheme.name.clone().into());
    cx.pending = Pending::Rename(id.to_string());
}

fn open_url_dialog(cx: &mut Ctx, ui: &AppWindow) {
    reset_dialog_fields(
        ui,
        "url",
        "从 URL 导入",
        "输入远程 Hosts 规则地址，导入后规则会保存为本地方案。",
        "导入",
        "取消",
        false,
        480.0,
        316.0,
    );
    cx.pending = Pending::ImportUrl;
}

fn open_options_dialog(cx: &mut Ctx, ui: &AppWindow) {
    reset_dialog_fields(
        ui,
        "options",
        "选项",
        "",
        "保存",
        "取消",
        false,
        450.0,
        300.0,
    );
    ui.set_opt_auto_backup(cx.store.settings.auto_backup);
    ui.set_opt_confirm_delete(cx.store.settings.confirm_delete);
    ui.set_opt_max_backups_text(cx.store.settings.max_backups.to_string().into());
    cx.pending = Pending::Options;
}

fn open_about_dialog(cx: &mut Ctx, ui: &AppWindow) {
    reset_dialog_fields(
        ui,
        "about",
        "关于",
        "",
        "关闭",
        "",
        false,
        480.0,
        392.0,
    );
    cx.pending = Pending::None;
}

fn handle_dialog_confirm(cx: &mut Ctx, state: &Arc<Mutex<Ctx>>, ui: &AppWindow) {
    match cx.pending.clone() {
        Pending::None => {
            close_dialog(cx, ui);
        }
        Pending::Rename(id) => {
            let name = ui.get_dialog_input().trim().to_string();
            if name.is_empty() {
                ui.set_dialog_message("方案名称不能为空".into());
                return;
            }
            if name.chars().count() > 64 {
                ui.set_dialog_message("方案名称不能超过 64 个字符".into());
                return;
            }
            if name.chars().any(|c| c.is_control()) {
                ui.set_dialog_message("方案名称包含无效字符".into());
                return;
            }
            let lower = name.to_lowercase();
            let conflict = cx
                .store
                .schemes
                .iter()
                .chain(cx.store.trash.iter())
                .any(|s| s.id != id && s.name.to_lowercase() == lower);
            if conflict {
                ui.set_dialog_message("已存在同名方案，请换一个名称".into());
                return;
            }
            if let Some(scheme) = cx.store.find_scheme_mut(&id) {
                scheme.name = name;
                scheme.updated_at = model::now_secs();
            } else if let Some(scheme) = cx.store.find_trash_mut(&id) {
                scheme.name = name;
                scheme.updated_at = model::now_secs();
            }
            close_dialog(cx, ui);
            let _ = save_store(cx);
            sync_all(cx, ui);
        }
        Pending::DeleteForever(id) => {
            close_dialog(cx, ui);
            execute_delete_forever(cx, ui, &id);
        }
        Pending::EmptyTrash => {
            close_dialog(cx, ui);
            execute_empty_trash(cx, ui);
        }
        Pending::ImportUrl => {
            let raw_url = ui.get_dialog_input().to_string();
            let raw_name = ui.get_dialog_input2().to_string();
            let url = match net::validate_url(&raw_url) {
                Ok(url) => url,
                Err(e) => {
                    ui.set_dialog_message(e.into());
                    return;
                }
            };
            let derived = net::derive_name(&raw_name, &url);
            let final_name = cx.store.unique_name(&derived, None);
            close_dialog(cx, ui);
            toast(cx, ui, "正在获取远程规则…", "info");
            spawn_import_url(state.clone(), ui, url, final_name);
        }
        Pending::Options => {
            let max_text = ui.get_opt_max_backups_text().to_string();
            let max_backups: usize = match max_text.trim().parse::<usize>() {
                Ok(n) if (1..=100).contains(&n) => n,
                _ => {
                    ui.set_dialog_message("备份保留数量需为 1–100 的整数".into());
                    return;
                }
            };
            cx.store.settings.auto_backup = ui.get_opt_auto_backup();
            cx.store.settings.confirm_delete = ui.get_opt_confirm_delete();
            cx.store.settings.max_backups = max_backups;
            close_dialog(cx, ui);
            let _ = save_store(cx);
            toast(cx, ui, "选项已保存", "success");
        }
    }
}

// ---------------- background work ----------------

fn spawn_import_url(state: Arc<Mutex<Ctx>>, ui: &AppWindow, url: String, name: String) {
    let weak_ui = ui.as_weak();
    std::thread::spawn(move || {
        let result = net::fetch_text(&url);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak_ui.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                match result {
                    Ok(text) => {
                        let mut scheme = Scheme::new(name.clone(), text);
                        scheme.source_url = Some(url);
                        let id = scheme.id.clone();
                        cx.store.schemes.push(scheme);
                        cx.store.settings.selected_id = Some(id);
                        cx.needs_apply = compute_needs_apply(cx);
                        let _ = save_store(cx);
                        sync_all(cx, &ui);
                        toast(cx, &ui, &format!("已导入「{name}」"), "success");
                    }
                    Err(e) => toast(cx, &ui, &format!("导入失败：{e}"), "error"),
                }
            }
        });
    });
}

fn spawn_remote_refresh(
    state: Arc<Mutex<Ctx>>,
    ui: &AppWindow,
    id: String,
    url: String,
    name: String,
) {
    let weak_ui = ui.as_weak();
    std::thread::spawn(move || {
        let result = net::fetch_text(&url);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak_ui.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                match result {
                    Ok(text) => {
                        let mut found = false;
                        let mut is_enabled = false;
                        if let Some(scheme) = cx.store.find_scheme_mut(&id) {
                            scheme.content = text;
                            scheme.updated_at = model::now_secs();
                            is_enabled = scheme.enabled;
                            found = true;
                        }
                        if !found {
                            return;
                        }
                        let mut apply_err = None;
                        if is_enabled {
                            if let Err(e) = apply_enabled(cx) {
                                cx.needs_apply = compute_needs_apply(cx);
                                apply_err = Some(e);
                            }
                        } else {
                            cx.needs_apply = compute_needs_apply(cx);
                        }
                        let _ = save_store(cx);
                        let selected = cx.selected_id();
                        sync_header(cx, &ui);
                        if selected == id || selected == SYSTEM_ID {
                            sync_editor(cx, &ui);
                        } else {
                            sync_status(cx, &ui);
                        }
                        match apply_err {
                            Some(e) => toast(
                                cx,
                                &ui,
                                &format!("已更新「{name}」，但应用到系统 Hosts 失败：{e}"),
                                "error",
                            ),
                            None => toast(cx, &ui, &format!("已更新「{name}」"), "success"),
                        }
                    }
                    Err(e) => toast(cx, &ui, &format!("更新「{name}」失败：{e}"), "error"),
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn edits_to_enabled_scheme_are_applied() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "switchhosts-native-app-test-{}-{stamp}",
            std::process::id()
        ));
        let data_dir = root.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let hosts_path = root.join("hosts");
        fs::write(&hosts_path, "127.0.0.1 localhost\n").unwrap();

        let mut scheme = Scheme::new("测试", "127.0.0.1 first.test");
        scheme.enabled = true;
        let id = scheme.id.clone();
        let mut store = Store::default();
        store.schemes.push(scheme);
        store.settings.selected_id = Some(id);
        store.settings.auto_backup = false;

        let mut cx = Ctx {
            store,
            store_path: data_dir.join("switches.json"),
            data_dir,
            hosts_path: hosts_path.clone(),
            system_content: fs::read_to_string(&hosts_path).unwrap(),
            needs_apply: false,
            pending: Pending::None,
            auto_save_pending: false,
            toast_seq: 0,
        };
        cx.needs_apply = compute_needs_apply(&cx);
        assert!(cx.needs_apply);

        assert!(apply_edited_scheme_if_needed(&mut cx).unwrap());
        assert!(!cx.needs_apply);
        let written = fs::read_to_string(&hosts_path).unwrap();
        assert!(written.contains("127.0.0.1 first.test"));

        let _ = fs::remove_dir_all(&root);
    }
}
