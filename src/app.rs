use crate::model::{self, Group, Scheme, Store, SYSTEM_ID};
use crate::{hosts, AppWindow, BackupRowData, DiffRowData, GroupPickRowData, SchemeRowData};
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
    Options,
    Backups,
    Rename(String),
    RenameGroup(String),
    New(Scheme),
    NewGroup,
    DeleteForever(String),
    EmptyTrash,
    RestoreBackup(String, bool),
    DiffBackup(String),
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
    selection: Vec<String>,
    anchor: Option<String>,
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
        selection: Vec::new(),
        anchor: None,
    };
    let state = Arc::new(Mutex::new(ctx));

    wire_callbacks(&ui, &state);

    {
        ui.window().on_close_requested(move || {
            // Close hides to the system tray; the process keeps running.
            // Real exit: tray icon right-click menu (退出) or the app menu.
            let _ = crate::platform::hide_main_window();
            CloseRequestResponse::KeepWindowShown
        });
    }

    {
        let mut guard = state.lock().unwrap();
        let cx = &mut *guard;
        ui.set_app_version(APP_VERSION.into());
        ui.set_platform_text(platform_text.into());
        ui.set_data_dir_text(cx.data_dir.to_string_lossy().to_string().into());
        ui.set_hosts_path_text(cx.hosts_path.to_string_lossy().to_string().into());
        ui.set_backups_dir_text(
            cx.data_dir
                .join("backups")
                .to_string_lossy()
                .to_string()
                .into(),
        );
        sync_all(cx, &ui);
        if let Some(err) = system_err {
            toast(cx, &ui, &err, "error");
        }
    }

    crate::platform::init_tray();
    crate::platform::center_main_window_with_retry();
    ui.show().map_err(|e| format!("界面运行失败：{e}"))?;
    slint::run_event_loop().map_err(|e| format!("界面运行失败：{e}"))?;

    crate::platform::remove_tray_icon();
    if let Ok(mut guard) = state.lock() {
        flush_store(&mut guard);
    }
    Ok(())
}

fn wire_callbacks(ui: &AppWindow, state: &Arc<Mutex<Ctx>>) {
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_select_scheme(move |id, ctrl, shift| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_select(&mut guard, &ui, &id, ctrl, shift);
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
                let selected = cx.selected_id();
                let group_id = cx
                    .store
                    .find_scheme(&selected)
                    .and_then(|s| s.group_id.clone());
                open_new_scheme_dialog(cx, &ui, group_id);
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
                if id == SYSTEM_ID {
                    do_reload_system(cx, &ui);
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
                if cx.selected_id() == SYSTEM_ID {
                    do_reload_system(cx, &ui);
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
                    "export" => do_export_all(cx, &ui),
                    "import" => do_import(cx, &ui),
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
                close_current_dialog(&mut guard, &ui);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_open_scheme_menu(move |id, trashed, is_system, is_group, x, y| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                let mut multi = 0i32;
                if !is_group && !trashed && !is_system {
                    if cx.selection.len() > 1 && cx.selection.iter().any(|s| s == id.as_str()) {
                        multi = cx.selection.len() as i32;
                    } else {
                        cx.selection = vec![id.to_string()];
                        cx.anchor = Some(id.to_string());
                    }
                }
                let height: f32 = if multi > 0 {
                    80.0
                } else if trashed || is_system {
                    123.0
                } else if is_group {
                    114.0
                } else {
                    191.0
                };
                let size = ui.window().size();
                let scale = ui.window().scale_factor();
                let width = size.width as f32 / scale;
                let height_px = size.height as f32 / scale;
                let max_x = (width - 196.0 - 6.0).max(4.0);
                let max_y = (height_px - height - 6.0).max(4.0);
                drop(guard);
                ui.set_ctx_multi(multi);
                ui.set_ctx_id(id);
                ui.set_ctx_trash(trashed);
                ui.set_ctx_system(is_system);
                ui.set_ctx_group(is_group);
                ui.set_ctx_x(x.clamp(4.0, max_x));
                ui.set_ctx_y(y.clamp(4.0, max_y));
                ui.set_ctx_open(true);
                ui.set_sidebar_menu_open(false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_open_sidebar_menu(move |x, y| {
            if let Some(ui) = weak.upgrade() {
                let size = ui.window().size();
                let scale = ui.window().scale_factor();
                let width = size.width as f32 / scale;
                let height_px = size.height as f32 / scale;
                let max_x = (width - 176.0 - 6.0).max(4.0);
                let max_y = (height_px - 80.0 - 6.0).max(4.0);
                ui.set_sidebar_menu_x(x.clamp(4.0, max_x));
                ui.set_sidebar_menu_y(y.clamp(4.0, max_y));
                ui.set_sidebar_menu_open(true);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_open_backups(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                open_backups_dialog(&mut guard, &ui);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_restore_backup(move |name| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                request_restore_backup(&mut guard, &ui, &name, false);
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
                    "rename-group" => open_rename_group_dialog(cx, &ui, &id),
                    "dissolve-group" => do_dissolve_group(cx, &ui, &id),
                    "trash-multi" => do_trash_many(cx, &ui),
                    "clear-multi" => {
                        cx.selection.clear();
                        cx.anchor = None;
                        ui.set_ctx_multi(0);
                        sync_sidebar(cx, &ui);
                    }
                    "new-scheme-in-group" => {
                        if cx.store.find_group(&id).is_some() {
                            open_new_scheme_dialog(cx, &ui, Some(id));
                        }
                    }
                    "move-group" => open_move_group_dialog(cx, &ui, &id),
                    _ => {}
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_toggle_group(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                do_toggle_group(&mut guard, &ui, &id);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_toggle_group_expand(move |id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                if let Some(group) = cx
                    .store
                    .groups
                    .iter_mut()
                    .find(|g| g.id == id.as_str())
                {
                    group.expanded = !group.expanded;
                    let _ = save_store(cx);
                    sync_sidebar(cx, &ui);
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_new_group(move || {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                let cx = &mut *guard;
                let name = cx.store.unique_group_name("新目录");
                reset_dialog_fields(&ui, "rename", "新建目录", "", "保存", "取消", false, 420.0, 182.0);
                ui.set_dialog_input(name.clone().into());
                cx.pending = Pending::NewGroup;
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_show_backup_diff(move |name| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                show_backup_diff(&mut guard, &ui, &name);
            }
        });
    }
    {
        let state = state.clone();
        let weak = ui.as_weak();
        ui.on_move_scheme_to_group(move |scheme_id, group_id| {
            if let Some(ui) = weak.upgrade() {
                let mut guard = state.lock().unwrap();
                execute_move_to_group(&mut guard, &ui, &scheme_id, &group_id);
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
        is_group: false,
        expanded: false,
        child: false,
        trashed,
        multi: false,
    }
}

fn group_row(group: &Group, all_enabled: bool, child_count: usize) -> SchemeRowData {
    SchemeRowData {
        id: group.id.clone().into(),
        name: format!("{} ({})", group.name, child_count).into(),
        enabled: all_enabled,
        is_system: false,
        is_group: true,
        expanded: group.expanded,
        child: false,
        trashed: false,
        multi: false,
    }
}

fn sync_sidebar(cx: &Ctx, ui: &AppWindow) {
    let mut rows: Vec<SchemeRowData> = Vec::with_capacity(cx.store.schemes.len() + cx.store.groups.len() + 1);
    rows.push(SchemeRowData {
        id: SYSTEM_ID.into(),
        name: "系统 Hosts".into(),
        enabled: false,
        is_system: true,
        is_group: false,
        expanded: false,
        child: false,
        trashed: false,
        multi: false,
    });
    for scheme in cx.store.schemes.iter().filter(|s| s.group_id.is_none()) {
        rows.push(scheme_row(scheme, false));
    }
    for group in &cx.store.groups {
        let children: Vec<&Scheme> = cx
            .store
            .schemes
            .iter()
            .filter(|s| s.group_id.as_deref() == Some(group.id.as_str()))
            .collect();
        let all_enabled = !children.is_empty() && children.iter().all(|s| s.enabled);
        rows.push(group_row(group, all_enabled, children.len()));
        if group.expanded {
            for child in children {
                let mut row = scheme_row(child, false);
                row.child = true;
                rows.push(row);
            }
        }
    }
    if cx.selection.len() > 1 {
        let primary = cx.selected_id();
        for row in rows.iter_mut() {
            if row.id != primary && cx.selection.iter().any(|s| s == row.id.as_str()) {
                row.multi = true;
            }
        }
    }
    ui.set_schemes(ModelRc::new(VecModel::from(rows)));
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
        ui.set_placeholder_text(
            if cx.system_content.is_empty() {
                "系统 Hosts 文件为空或无法读取"
            } else {
                ""
            }
            .into(),
        );
    }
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

fn select_primary(cx: &mut Ctx, ui: &AppWindow, id: &str) -> bool {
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
        return false;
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
    true
}

fn visible_scheme_ids(cx: &Ctx) -> Vec<String> {
    let mut ids: Vec<String> = cx
        .store
        .schemes
        .iter()
        .filter(|s| s.group_id.is_none())
        .map(|s| s.id.clone())
        .collect();
    for group in &cx.store.groups {
        if !group.expanded {
            continue;
        }
        for s in cx
            .store
            .schemes
            .iter()
            .filter(|s| s.group_id.as_deref() == Some(group.id.as_str()))
        {
            ids.push(s.id.clone());
        }
    }
    ids
}

fn do_select(cx: &mut Ctx, ui: &AppWindow, id: &str, ctrl: bool, shift: bool) {
    if !ctrl && !shift {
        let changed = cx.selection.len() != 1 || cx.selection.first().map(|s| s.as_str()) != Some(id);
        cx.selection = vec![id.to_string()];
        cx.anchor = Some(id.to_string());
        if !select_primary(cx, ui, id) && changed {
            sync_sidebar(cx, ui);
        }
        return;
    }
    if shift {
        let visible = visible_scheme_ids(cx);
        let anchor = cx.anchor.clone().unwrap_or_else(|| cx.selected_id());
        if let (Some(a), Some(b)) = (
            visible.iter().position(|v| v == &anchor),
            visible.iter().position(|v| v == id),
        ) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            cx.selection = visible[lo..=hi].to_vec();
        } else {
            cx.selection = vec![id.to_string()];
        }
        select_primary(cx, ui, id);
        return;
    }
    // ctrl: toggle membership, only meaningful for regular schemes
    if cx.store.find_scheme(id).is_none() {
        cx.selection.clear();
        cx.anchor = Some(id.to_string());
        select_primary(cx, ui, id);
        return;
    }
    if cx.selection.is_empty() {
        cx.selection.push(cx.selected_id());
    }
    cx.anchor = Some(id.to_string());
    if let Some(pos) = cx.selection.iter().position(|s| s == id) {
        if cx.selection.len() == 1 {
            return;
        }
        cx.selection.remove(pos);
        if id == cx.selected_id() {
            let new_primary = cx.selection.last().cloned().unwrap();
            select_primary(cx, ui, &new_primary);
        } else {
            sync_sidebar(cx, ui);
        }
        return;
    }
    cx.selection.push(id.to_string());
    select_primary(cx, ui, id);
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
    cx.selection.retain(|s| s != id);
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

fn do_trash_many(cx: &mut Ctx, ui: &AppWindow) {
    let ids: Vec<String> = cx.selection.clone();
    let mut removed: Vec<(usize, Scheme)> = Vec::new();
    for id in &ids {
        if let Some(pos) = cx.store.schemes.iter().position(|s| s.id == *id) {
            let mut scheme = cx.store.schemes.remove(pos);
            scheme.enabled = false;
            scheme.updated_at = model::now_secs();
            cx.store.trash.push(scheme.clone());
            removed.push((pos, scheme));
        }
    }
    if removed.is_empty() {
        return;
    }
    let n = removed.len();
    if cx
        .store
        .settings
        .selected_id
        .as_deref()
        .map_or(false, |sel| ids.iter().any(|i| i == sel))
    {
        cx.store.settings.selected_id = Some(SYSTEM_ID.to_string());
    }
    cx.selection.clear();
    cx.anchor = None;
    match apply_enabled(cx) {
        Ok(()) => {
            let _ = save_store(cx);
            sync_all(cx, ui);
            toast(cx, ui, &format!("已将 {n} 个方案移到回收站"), "success");
        }
        Err(e) => {
            for (pos, scheme) in removed.into_iter().rev() {
                cx.store.trash.pop();
                cx.store.schemes.insert(pos, scheme);
            }
            cx.needs_apply = compute_needs_apply(cx);
            sync_all(cx, ui);
            toast(cx, ui, &format!("无法批量移到回收站：{e}"), "error");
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

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn format_backup_time(millis: u64, offset_minutes: i64, size: u64) -> String {
    let secs = (millis / 1000) as i64 + offset_minutes * 60;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let (h, mi) = (rem / 3600, (rem % 3600) / 60);
    format!(
        "{y:04}-{m:02}-{d:02} {h:02}:{mi:02} · {}",
        human_size(size as usize)
    )
}

fn parse_backup_millis(name: &str) -> Option<u64> {
    let rest = name.strip_prefix("hosts-")?.strip_suffix(".bak")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() < 11 {
        return None;
    }
    digits.parse::<u64>().ok()
}

fn open_backups_dialog(cx: &mut Ctx, ui: &AppWindow) {
    let offset = crate::platform::utc_offset_minutes() as i64;
    let rows: Vec<BackupRowData> = hosts::list_backups(&cx.data_dir)
        .iter()
        .rev()
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.to_string();
            let size = fs::metadata(path).ok()?.len();
            let info = match parse_backup_millis(&name) {
                Some(millis) => format_backup_time(millis, offset, size),
                None => human_size(size as usize),
            };
            Some(BackupRowData {
                name: name.into(),
                info: info.into(),
            })
        })
        .collect();
    let list_h = (rows.len().min(5) as f32 * 36.0 + 8.0).max(56.0);
    let dialog_h = if rows.is_empty() { 190.0 } else { 142.0 + list_h };
    ui.set_backup_items(ModelRc::new(VecModel::from(rows)));
    reset_dialog_fields(ui, "backups", "备份与还原", "", "关闭", "", false, 540.0, dialog_h);
    cx.pending = Pending::Backups;
}

fn request_restore_backup(cx: &mut Ctx, ui: &AppWindow, name: &str, from_diff: bool) {
    if !name.starts_with("hosts-") || !name.ends_with(".bak") {
        return;
    }
    let message = format!(
        "确定将系统 Hosts 还原到备份「{name}」吗？\n当前系统 Hosts 会先自动备份一次。"
    );
    reset_dialog_fields(
        ui,
        "confirm",
        "还原备份",
        &message,
        "还原",
        "取消",
        false,
        470.0,
        190.0,
    );
    cx.pending = Pending::RestoreBackup(name.to_string(), from_diff);
}

fn execute_restore_backup(cx: &mut Ctx, ui: &AppWindow, name: &str) {
    let Some(path) = hosts::list_backups(&cx.data_dir)
        .into_iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(name))
    else {
        toast(cx, ui, "未找到该备份文件", "error");
        return;
    };
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            toast(cx, ui, &format!("读取备份失败：{e}"), "error");
            return;
        }
    };
    let content = hosts::normalize_newlines(&hosts::decode_hosts_bytes(&bytes));
    let current = match hosts::read_hosts(&cx.hosts_path) {
        Ok(c) => c,
        Err(e) => {
            toast(cx, ui, &format!("读取系统 Hosts 失败：{e}"), "error");
            return;
        }
    };
    if cx.store.settings.auto_backup {
        let _ = hosts::create_backup(&cx.data_dir, &current, cx.store.settings.max_backups);
    }
    match hosts::write_hosts(&cx.hosts_path, &cx.data_dir, &content) {
        Ok(()) => {
            cx.system_content = content;
            cx.needs_apply = compute_needs_apply(cx);
            let _ = save_store(cx);
            sync_all(cx, ui);
            toast(cx, ui, &format!("已还原备份「{name}」"), "success");
        }
        Err(e) => {
            cx.needs_apply = compute_needs_apply(cx);
            sync_status(cx, ui);
            toast(cx, ui, &format!("还原失败：{e}"), "error");
        }
    }
}

// ---------------- groups ----------------

fn do_toggle_group(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let Some(group) = cx.store.find_group(id).cloned() else {
        return;
    };
    let children: Vec<String> = cx
        .store
        .schemes
        .iter()
        .filter(|s| s.group_id.as_deref() == Some(id))
        .map(|s| s.id.clone())
        .collect();
    if children.is_empty() {
        toast(cx, ui, "目录下没有方案", "info");
        return;
    }
    let all_enabled = children
        .iter()
        .all(|cid| cx.store.find_scheme(cid).is_some_and(|s| s.enabled));
    let target = !all_enabled;
    let old_states: Vec<(String, bool)> = children
        .iter()
        .filter_map(|cid| {
            cx.store
                .find_scheme(cid)
                .map(|s| (s.id.clone(), s.enabled))
        })
        .collect();
    for cid in &children {
        if let Some(scheme) = cx.store.find_scheme_mut(cid) {
            scheme.enabled = target;
        }
    }
    cx.needs_apply = compute_needs_apply(cx);
    match apply_enabled(cx) {
        Ok(()) => {
            let _ = save_store(cx);
            sync_sidebar(cx, ui);
            sync_header(cx, ui);
            if cx.selected_id() == SYSTEM_ID {
                sync_editor(cx, ui);
            } else {
                sync_status(cx, ui);
            }
            toast(
                cx,
                ui,
                &format!(
                    "已{}目录「{}」下的全部方案",
                    if target { "启用" } else { "停用" },
                    group.name
                ),
                "success",
            );
        }
        Err(e) => {
            for (cid, enabled) in &old_states {
                if let Some(scheme) = cx.store.find_scheme_mut(cid) {
                    scheme.enabled = *enabled;
                }
            }
            cx.needs_apply = compute_needs_apply(cx);
            sync_sidebar(cx, ui);
            sync_status(cx, ui);
            toast(cx, ui, &format!("切换目录失败：{e}"), "error");
        }
    }
}

fn open_rename_group_dialog(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    let Some(group) = cx.store.find_group(id) else {
        return;
    };
    reset_dialog_fields(
        ui,
        "rename",
        "重命名目录",
        "",
        "保存",
        "取消",
        false,
        420.0,
        182.0,
    );
    ui.set_dialog_input(group.name.clone().into());
    cx.pending = Pending::RenameGroup(id.to_string());
}

fn open_new_scheme_dialog(cx: &mut Ctx, ui: &AppWindow, group_id: Option<String>) {
    // The scheme is only actually created after the user confirms in the dialog.
    let name = cx.store.next_new_name();
    let mut scheme = Scheme::new(name.clone(), "");
    if let Some(gid) = group_id.as_deref() {
        if let Some(group) = cx.store.groups.iter_mut().find(|g| g.id == gid) {
            group.expanded = true;
            sync_sidebar(cx, ui);
        }
    }
    scheme.group_id = group_id;
    reset_dialog_fields(
        ui,
        "rename",
        "新建方案",
        "",
        "保存",
        "取消",
        false,
        420.0,
        182.0,
    );
    ui.set_dialog_input(name.into());
    cx.pending = Pending::New(scheme);
}

fn do_dissolve_group(cx: &mut Ctx, ui: &AppWindow, id: &str) {
    if cx.store.find_group(id).is_none() {
        return;
    }
    let name = cx
        .store
        .find_group(id)
        .map(|g| g.name.clone())
        .unwrap_or_default();
    for scheme in cx.store.schemes.iter_mut() {
        if scheme.group_id.as_deref() == Some(id) {
            scheme.group_id = None;
        }
    }
    cx.store.groups.retain(|g| g.id != id);
    let _ = save_store(cx);
    sync_all(cx, ui);
    toast(cx, ui, &format!("已解散目录「{name}」，方案移至顶层"), "success");
}

fn open_move_group_dialog(cx: &mut Ctx, ui: &AppWindow, scheme_id: &str) {
    if cx.store.find_scheme(scheme_id).is_none() {
        return;
    }
    let rows: Vec<GroupPickRowData> = cx
        .store
        .groups
        .iter()
        .map(|g| GroupPickRowData {
            id: g.id.clone().into(),
            name: g.name.clone().into(),
        })
        .collect();
    ui.set_move_group_items(ModelRc::new(VecModel::from(rows)));
    ui.set_ctx_move_scheme_id(scheme_id.into());
    reset_dialog_fields(
        ui,
        "move-group",
        "移动到目录",
        "",
        "关闭",
        "",
        false,
        400.0,
        280.0,
    );
    cx.pending = Pending::None;
}

fn execute_move_to_group(cx: &mut Ctx, ui: &AppWindow, scheme_id: &str, group_id: &str) {
    let Some(scheme) = cx.store.find_scheme(scheme_id).cloned() else {
        return;
    };
    let target = if group_id.is_empty() {
        None
    } else if cx.store.find_group(group_id).is_some() {
        Some(group_id.to_string())
    } else {
        return;
    };
    let label = target
        .as_ref()
        .and_then(|gid| cx.store.find_group(gid))
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "（无目录）".to_string());
    close_dialog(cx, ui);
    if let Some(scheme) = cx.store.find_scheme_mut(scheme_id) {
        scheme.group_id = target;
        scheme.updated_at = model::now_secs();
    }
    let _ = save_store(cx);
    sync_all(cx, ui);
    toast(
        cx,
        ui,
        &format!("已将「{}」移动到 {}", scheme.name, label),
        "success",
    );
}

// ---------------- backup diff ----------------

fn compute_host_diff(current: &str, backup: &str) -> Vec<DiffRowData> {
    let split = |text: &str| -> Vec<String> {
        let mut lines: Vec<String> = text
            .split('\n')
            .map(|line| line.trim_end().to_string())
            .collect();
        while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
            lines.pop();
        }
        lines
    };
    const MAX_LINES: usize = 1200;
    let a: Vec<String> = {
        let mut v = split(current);
        v.truncate(MAX_LINES);
        v
    };
    let b: Vec<String> = {
        let mut v = split(backup);
        v.truncate(MAX_LINES);
        v
    };
    let n = a.len();
    let m = b.len();

    // LCS table for line alignment
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    // walk to paired (left, right) line indexes
    let mut pairs: Vec<(Option<usize>, Option<usize>)> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            pairs.push((Some(i), Some(j)));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            pairs.push((Some(i), None));
            i += 1;
        } else {
            pairs.push((None, Some(j)));
            j += 1;
        }
    }
    while i < n {
        pairs.push((Some(i), None));
        i += 1;
    }
    while j < m {
        pairs.push((None, Some(j)));
        j += 1;
    }

    // pair up adjacent left-only / right-only runs as "changed" rows
    let mut rows: Vec<DiffRowData> = Vec::new();
    let mut k = 0usize;
    while k < pairs.len() {
        match pairs[k] {
            (Some(l), Some(r)) => {
                rows.push(DiffRowData {
                    kind: "same".into(),
                    left: a[l].clone().into(),
                    right: b[r].clone().into(),
                });
                k += 1;
            }
            (None, Some(r)) => {
                rows.push(DiffRowData {
                    kind: "right".into(),
                    left: "".into(),
                    right: b[r].clone().into(),
                });
                k += 1;
            }
            (Some(l), None) => {
                let mut run_left = vec![l];
                let mut k2 = k + 1;
                while k2 < pairs.len()
                    && pairs[k2].0.is_some()
                    && pairs[k2].1.is_none()
                {
                    run_left.push(pairs[k2].0.unwrap());
                    k2 += 1;
                }
                let mut run_right: Vec<usize> = Vec::new();
                while k2 < pairs.len()
                    && pairs[k2].0.is_none()
                    && pairs[k2].1.is_some()
                {
                    run_right.push(pairs[k2].1.unwrap());
                    k2 += 1;
                }
                let len = run_left.len().max(run_right.len());
                for t in 0..len {
                    let left = run_left.get(t).map(|idx| a[*idx].clone());
                    let right = run_right.get(t).map(|idx| b[*idx].clone());
                    let kind = match (&left, &right) {
                        (Some(_), Some(_)) => "changed",
                        (Some(_), None) => "left",
                        (None, Some(_)) => "right",
                        _ => "same",
                    };
                    rows.push(DiffRowData {
                        kind: kind.into(),
                        left: left.unwrap_or_default().into(),
                        right: right.unwrap_or_default().into(),
                    });
                }
                k = k2;
            }
            (None, None) => {
                k += 1;
            }
        }
    }
    rows
}

fn show_backup_diff(cx: &mut Ctx, ui: &AppWindow, name: &str) {
    let Some(path) = hosts::list_backups(&cx.data_dir)
        .into_iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(name))
    else {
        toast(cx, ui, "未找到该备份文件", "error");
        return;
    };
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            toast(cx, ui, &format!("读取备份失败：{e}"), "error");
            return;
        }
    };
    let backup_content = hosts::normalize_newlines(&hosts::decode_hosts_bytes(&bytes));
    let current = hosts::read_hosts(&cx.hosts_path).unwrap_or_else(|_| cx.system_content.clone());
    let rows = compute_host_diff(&current, &backup_content);
    ui.set_diff_items(ModelRc::new(VecModel::from(rows)));
    reset_dialog_fields(
        ui,
        "backup-diff",
        &format!("备份对比 · {name}"),
        "",
        "还原",
        "关闭",
        false,
        640.0,
        500.0,
    );
    cx.pending = Pending::DiffBackup(name.to_string());
}


fn do_export_all(cx: &mut Ctx, ui: &AppWindow) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("SwitchHosts 备份", &["json"])
        .add_filter("所有文件", &["*"])
        .set_file_name("switchhosts-backup.json")
        .set_title("导出全部方案")
        .save_file()
    else {
        return;
    };
    let json = crate::dataio::export_native_json(&cx.store);
    match fs::write(&path, json.as_bytes()) {
        Ok(()) => {
            let label = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string());
            toast(
                cx,
                ui,
                &format!(
                    "已导出 {} 个方案、{} 个目录（含回收站）到 {}",
                    cx.store.schemes.len(),
                    cx.store.groups.len(),
                    label
                ),
                "success",
            );
        }
        Err(e) => toast(cx, ui, &format!("导出失败：{e}"), "error"),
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
        .add_filter("支持的文件", &["json", "txt", "hosts"])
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
            match crate::dataio::parse_native(&text) {
                Ok(Some((schemes, groups, trash))) => {
                    // remap group ids that collide with existing ids,
                    // so the folder structure survives the import
                    let group_count = groups.len();
                    let mut id_map = std::collections::HashMap::new();
                    for group in groups {
                        let new_id = if cx.store.groups.iter().any(|g| g.id == group.id) {
                            let fresh = cx.store.new_group_id();
                            id_map.insert(group.id.clone(), fresh.clone());
                            fresh
                        } else {
                            group.id.clone()
                        };
                        cx.store.groups.push(Group {
                            id: new_id,
                            name: cx.store.unique_group_name(&group.name),
                            expanded: group.expanded,
                        });
                    }
                    let scheme_count = schemes.len();
                    let trash_count = trash.len();
                    for mut scheme in schemes {
                        if let Some(gid) = &scheme.group_id {
                            if let Some(mapped) = id_map.get(gid) {
                                scheme.group_id = Some(mapped.clone());
                            } else if !cx.store.groups.iter().any(|g| &g.id == gid) {
                                scheme.group_id = None;
                            }
                        }
                        scheme.name = cx.store.unique_name(&scheme.name, None);
                        cx.store.schemes.push(scheme);
                    }
                    for mut scheme in trash {
                        scheme.group_id = None;
                        scheme.name = cx.store.unique_name(&scheme.name, None);
                        cx.store.trash.push(scheme);
                    }
                    cx.needs_apply = compute_needs_apply(cx);
                    let _ = save_store(cx);
                    sync_all(cx, ui);
                    if scheme_count + trash_count == 0 && group_count == 0 {
                        toast(cx, ui, "文件中没有可导入的内容", "info");
                    } else {
                        toast(
                            cx,
                            ui,
                            &format!(
                                "已导入 {scheme_count} 个方案、{group_count} 个目录、回收站 {trash_count} 个",
                            ),
                            "success",
                        );
                    }
                }
                Ok(None) => {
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

/// Close the topmost dialog, returning to the previous one when it
/// was opened from another dialog (backups -> options, diff -> backups).
fn close_current_dialog(cx: &mut Ctx, ui: &AppWindow) {
    match cx.pending.clone() {
        Pending::Backups => open_options_dialog(cx, ui),
        Pending::DiffBackup(_) => open_backups_dialog(cx, ui),
        Pending::RestoreBackup(name, from_diff) => {
            if from_diff {
                show_backup_diff(cx, ui, &name);
            } else {
                open_backups_dialog(cx, ui);
            }
        }
        _ => close_dialog(cx, ui),
    }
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
        330.0,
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

fn validate_scheme_name(
    store: &Store,
    name: &str,
    exclude_id: Option<&str>,
) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("方案名称不能为空".into());
    }
    if name.chars().count() > 64 {
        return Err("方案名称不能超过 64 个字符".into());
    }
    if name.chars().any(|c| c.is_control()) {
        return Err("方案名称包含无效字符".into());
    }
    let lower = name.to_lowercase();
    if store
        .schemes
        .iter()
        .chain(store.trash.iter())
        .any(|s| Some(s.id.as_str()) != exclude_id && s.name.to_lowercase() == lower)
    {
        return Err("已存在同名方案，请换一个名称".into());
    }
    Ok(name.to_string())
}

fn handle_dialog_confirm(cx: &mut Ctx, _state: &Arc<Mutex<Ctx>>, ui: &AppWindow) {
    match cx.pending.clone() {
        Pending::None => {
            close_current_dialog(cx, ui);
        }
        Pending::Rename(id) => {
            let name = match validate_scheme_name(&cx.store, &ui.get_dialog_input(), Some(&id)) {
                Ok(name) => name,
                Err(e) => {
                    ui.set_dialog_message(e.into());
                    return;
                }
            };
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
        Pending::RenameGroup(id) => {
            let name = ui.get_dialog_input().trim().to_string();
            if name.is_empty() {
                ui.set_dialog_message("目录名称不能为空".into());
                return;
            }
            if name.chars().count() > 64 || name.chars().any(|c| c.is_control()) {
                ui.set_dialog_message("目录名称包含无效字符".into());
                return;
            }
            let final_name = cx.store.unique_group_name(&name);
            if let Some(group) = cx.store.groups.iter_mut().find(|g| g.id == id) {
                group.name = final_name;
            }
            close_dialog(cx, ui);
            let _ = save_store(cx);
            sync_all(cx, ui);
        }
        Pending::New(scheme) => {
            let name = match validate_scheme_name(&cx.store, &ui.get_dialog_input(), None) {
                Ok(name) => name,
                Err(e) => {
                    ui.set_dialog_message(e.into());
                    return;
                }
            };
            close_dialog(cx, ui);
            let mut scheme = scheme;
            scheme.name = name;
            scheme.updated_at = model::now_secs();
            let id = scheme.id.clone();
            cx.store.schemes.push(scheme);
            cx.store.settings.selected_id = Some(id);
            cx.needs_apply = compute_needs_apply(cx);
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
        Pending::NewGroup => {
            let name = ui.get_dialog_input().trim().to_string();
            if name.is_empty() {
                ui.set_dialog_message("目录名称不能为空".into());
                return;
            }
            if name.chars().count() > 64 || name.chars().any(|c| c.is_control()) {
                ui.set_dialog_message("目录名称包含无效字符".into());
                return;
            }
            let final_name = cx.store.unique_group_name(&name);
            close_dialog(cx, ui);
            let group = Group {
                id: cx.store.new_group_id(),
                name: final_name,
                expanded: true,
            };
            cx.store.groups.push(group);
            let _ = save_store(cx);
            sync_all(cx, ui);
            toast(cx, ui, "已创建目录", "success");
        }
        Pending::DiffBackup(name) => {
            request_restore_backup(cx, ui, &name, true);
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
        Pending::Backups => {
            close_current_dialog(cx, ui);
        }
        Pending::RestoreBackup(name, _from_diff) => {
            close_dialog(cx, ui);
            execute_restore_backup(cx, ui, &name);
            open_backups_dialog(cx, ui);
        }
    }
}

// ---------------- background work ----------------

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
            selection: Vec::new(),
            anchor: None,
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

#[cfg(test)]
mod diff_tests {
    use super::*;

    #[test]
    fn diff_aligns_sides() {
        let current = "a\nb\nc\nd";
        let backup = "a\nx\nc\nd\ne";
        let rows = compute_host_diff(current, backup);
        // a same, b/x changed, c same, d same, e right-only
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].kind, "same");
        assert_eq!(rows[0].left, "a");
        assert_eq!(rows[1].kind, "changed");
        assert_eq!(rows[1].left, "b");
        assert_eq!(rows[1].right, "x");
        assert_eq!(rows[2].kind, "same");
        assert_eq!(rows[3].kind, "same");
        assert_eq!(rows[4].kind, "right");
        assert_eq!(rows[4].right, "e");
    }

    #[test]
    fn diff_identical_content() {
        let rows = compute_host_diff("a\nb", "a\nb");
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.kind == "same"));
    }
}
