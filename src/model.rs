use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SYSTEM_ID: &str = "__system__";

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Scheme {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub group_id: Option<String>,
}

impl Scheme {
    pub fn new(name: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            content: content.into(),
            enabled: false,
            source_url: None,
            updated_at: now_secs(),
            group_id: None,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub expanded: bool,
}

fn default_max_backups() -> usize {
    10
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_true")]
    pub auto_backup: bool,
    #[serde(default = "default_max_backups")]
    pub max_backups: usize,
    #[serde(default = "default_true")]
    pub confirm_delete: bool,
    #[serde(default)]
    pub trash_expanded: bool,
    #[serde(default)]
    pub selected_id: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_backup: true,
            max_backups: default_max_backups(),
            confirm_delete: true,
            trash_expanded: false,
            selected_id: Some(SYSTEM_ID.to_string()),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub schemes: Vec<Scheme>,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub trash: Vec<Scheme>,
    #[serde(default)]
    pub settings: Settings,
}

impl Store {
    pub fn load(path: &Path) -> Store {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => return Store::default(),
        };
        match serde_json::from_str::<Store>(&text) {
            Ok(mut store) => {
                store.sanitize();
                store
            }
            Err(_) => {
                let stamp = now_secs();
                let backup = path.with_extension(format!("corrupt-{stamp}.json"));
                let _ = fs::rename(path, backup);
                Store::default()
            }
        }
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("无法创建数据目录：{e}"))?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| format!("序列化配置失败：{e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("写入配置失败：{e}"))?;
        fs::rename(&tmp, path).map_err(|e| format!("保存配置失败：{e}"))?;
        Ok(())
    }

    pub fn sanitize(&mut self) {
        self.version = 1;
        if self.settings.max_backups == 0 {
            self.settings.max_backups = default_max_backups();
        }
        if self.settings.max_backups > 100 {
            self.settings.max_backups = 100;
        }
        for (i, scheme) in self.schemes.iter_mut().enumerate() {
            if scheme.id.is_empty() || scheme.id == SYSTEM_ID {
                scheme.id = format!("s{}-{}", now_secs(), i);
            }
            scheme.name = scheme.name.trim().to_string();
            if scheme.name.is_empty() {
                scheme.name = format!("未命名方案 {}", i + 1);
            }
            scheme.content = scheme.content.replace("\r\n", "\n").replace('\r', "\n");
        }
        for scheme in &mut self.trash {
            scheme.enabled = false;
            scheme.content = scheme.content.replace("\r\n", "\n").replace('\r', "\n");
            scheme.group_id = None;
        }
        let group_ids: std::collections::HashSet<&str> = self
            .groups
            .iter()
            .map(|g| g.id.as_str())
            .collect();
        for scheme in &mut self.schemes {
            if let Some(gid) = &scheme.group_id {
                if !group_ids.contains(gid.as_str()) {
                    scheme.group_id = None;
                }
            }
        }
        for group in &mut self.groups {
            group.name = group.name.trim().to_string();
        }
        self.groups.retain(|g| !g.name.is_empty());
        if let Some(id) = &self.settings.selected_id {
            let valid = id == SYSTEM_ID
                || self.schemes.iter().any(|s| &s.id == id)
                || self.trash.iter().any(|s| &s.id == id);
            if !valid {
                self.settings.selected_id = Some(SYSTEM_ID.to_string());
            }
        } else {
            self.settings.selected_id = Some(SYSTEM_ID.to_string());
        }
    }

    pub fn enabled_contents(&self) -> Vec<String> {
        self.schemes
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.content.clone())
            .collect()
    }

    pub fn unique_name(&self, base: &str, exclude_id: Option<&str>) -> String {
        let base = base.trim();
        let base = if base.is_empty() { "新方案" } else { base };
        let exists = |candidate: &str| {
            let needle = candidate.to_lowercase();
            self.schemes
                .iter()
                .chain(self.trash.iter())
                .any(|s| Some(s.id.as_str()) != exclude_id && s.name.to_lowercase() == needle)
        };
        if !exists(base) {
            return base.to_string();
        }
        for n in 2..10_000 {
            let candidate = format!("{base} {n}");
            if !exists(&candidate) {
                return candidate;
            }
        }
        format!("{base} {}", now_secs())
    }

    pub fn next_new_name(&self) -> String {
        self.unique_name("新方案", None)
    }

    pub fn find_group(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn unique_group_name(&self, base: &str) -> String {
        let base = base.trim();
        let base = if base.is_empty() { "新目录" } else { base };
        let exists = |candidate: &str| {
            let needle = candidate.to_lowercase();
            self.groups.iter().any(|g| g.name.to_lowercase() == needle)
        };
        if !exists(base) {
            return base.to_string();
        }
        for n in 2..10_000 {
            let candidate = format!("{base} {n}");
            if !exists(&candidate) {
                return candidate;
            }
        }
        format!("{base} {}", now_secs())
    }

    pub fn new_group_id(&self) -> String {
        loop {
            let id = format!("g{}", new_id());
            if self.groups.iter().all(|g| g.id != id) {
                return id;
            }
        }
    }

    pub fn find_scheme(&self, id: &str) -> Option<&Scheme> {
        self.schemes.iter().find(|s| s.id == id)
    }

    pub fn find_scheme_mut(&mut self, id: &str) -> Option<&mut Scheme> {
        self.schemes.iter_mut().find(|s| s.id == id)
    }

    pub fn find_trash(&self, id: &str) -> Option<&Scheme> {
        self.trash.iter().find(|s| s.id == id)
    }

    pub fn find_trash_mut(&mut self, id: &str) -> Option<&mut Scheme> {
        self.trash.iter_mut().find(|s| s.id == id)
    }
}

pub fn new_id() -> String {
    let count = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("s{nanos:x}{count:x}")
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names_avoid_active_and_trash() {
        let mut store = Store::default();
        let mut a = Scheme::new("移动测试", "");
        a.id = "a".into();
        let mut b = Scheme::new("移动测试 2", "");
        b.id = "b".into();
        let mut t = Scheme::new("移动测试 3", "");
        t.id = "t".into();
        store.schemes = vec![a, b];
        store.trash = vec![t];
        assert_eq!(store.unique_name("移动测试", None), "移动测试 4");
        assert_eq!(store.unique_name("移动测试", Some("b")), "移动测试 2");
        assert_eq!(store.unique_name("新方案", None), "新方案");
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("swh-model-test-{}", new_id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("switches.json");
        let mut store = Store::default();
        let mut scheme = Scheme::new("测试", "127.0.0.1 a.test\r\n");
        scheme.enabled = true;
        store.schemes.push(scheme.clone());
        store.settings.selected_id = Some(scheme.id.clone());
        store.save_atomic(&path).unwrap();
        let loaded = Store::load(&path);
        assert_eq!(loaded.schemes.len(), 1);
        assert_eq!(loaded.schemes[0].name, "测试");
        assert_eq!(loaded.schemes[0].content, "127.0.0.1 a.test\n");
        assert_eq!(loaded.settings.selected_id.as_deref(), Some(scheme.id.as_str()));
        let _ = fs::remove_dir_all(&dir);
    }
}
