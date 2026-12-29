use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MANAGED_START: &str = "# --- SWITCHHOSTS_CONTENT_START ---";
pub const MANAGED_END: &str = "# --- SWITCHHOSTS_CONTENT_END ---";
const NATIVE_START: &str = "# ===== SwitchHosts Native Managed Start =====";
const NATIVE_END: &str = "# ===== SwitchHosts Native Managed End =====";

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SWITCHHOSTS_NATIVE_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        if !appdata.is_empty() {
            return PathBuf::from(appdata).join("SwitchHostsNative");
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        return PathBuf::from(home).join(".switchhosts-native");
    }
    PathBuf::from(".switchhosts-native")
}

pub fn system_hosts_path() -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root)
            .join("System32")
            .join("drivers")
            .join("etc")
            .join("hosts")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/etc/hosts")
    }
}

pub fn hosts_path() -> PathBuf {
    #[cfg(debug_assertions)]
    {
        if let Some(p) = std::env::var_os("SWITCHHOSTS_NATIVE_HOSTS_FILE") {
            if !p.is_empty() {
                return PathBuf::from(p);
            }
        }
    }
    system_hosts_path()
}

pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn decode_hosts_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn read_hosts(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path)
        .map_err(|e| format!("无法读取系统 Hosts（{}）：{e}", path.display()))?;
    Ok(normalize_newlines(&decode_hosts_bytes(&bytes)))
}

fn is_start_marker(line: &str) -> bool {
    line == MANAGED_START || line == NATIVE_START
}

fn is_end_marker(line: &str) -> bool {
    line == MANAGED_END || line == NATIVE_END
}

/// Everything before the SwitchHosts-managed section, without trailing blank lines.
pub fn extract_base(content: &str) -> String {
    let normalized = normalize_newlines(content);
    let mut offset = 0usize;
    for line in normalized.split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n').trim();
        if is_start_marker(trimmed) {
            return normalized[..offset]
                .trim_end_matches(['\r', '\n'])
                .to_string();
        }
        offset += line.len();
    }
    normalized.trim_end_matches(['\r', '\n']).to_string()
}

/// The content inside a previously managed section, used to migrate old rules.
pub fn extract_managed(content: &str) -> Option<String> {
    let normalized = normalize_newlines(content);
    let lines: Vec<&str> = normalized.split('\n').collect();
    let start = lines.iter().position(|l| is_start_marker(l.trim()))?;
    let mut end = lines.len();
    if let Some(rel) = lines[start + 1..]
        .iter()
        .position(|l| is_end_marker(l.trim()))
    {
        end = start + 1 + rel;
    }
    let mut slice = &lines[start + 1..end];
    while slice.first().is_some_and(|l| l.trim().is_empty()) {
        slice = &slice[1..];
    }
    while slice.last().is_some_and(|l| l.trim().is_empty()) {
        slice = &slice[..slice.len() - 1];
    }
    if slice.iter().all(|l| l.trim().is_empty()) {
        None
    } else {
        Some(slice.join("\n"))
    }
}

pub fn merge_hosts(base_content: &str, enabled_contents: &[String]) -> String {
    let base = extract_base(base_content);
    let mut parts: Vec<String> = Vec::new();
    for content in enabled_contents {
        let normalized = normalize_newlines(content);
        let trimmed = normalized.trim_matches('\n').trim_end();
        if !trimmed.trim().is_empty() {
            parts.push(trimmed.to_string());
        }
    }
    let joined = parts.join("\n\n");
    if joined.is_empty() {
        return if base.is_empty() {
            String::new()
        } else {
            format!("{base}\n")
        };
    }
    let mut out = String::new();
    if !base.is_empty() {
        out.push_str(&base);
        out.push_str("\n\n");
    }
    out.push_str(MANAGED_START);
    out.push_str("\n\n");
    out.push_str(&joined);
    out.push('\n');
    out
}

pub fn comparable_hosts(content: &str) -> String {
    normalize_newlines(content)
        .trim_end_matches('\n')
        .to_string()
}

pub fn backups_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("backups")
}

pub fn list_backups(data_dir: &Path) -> Vec<PathBuf> {
    let dir = backups_dir(data_dir);
    let mut files: Vec<PathBuf> = match fs::read_dir(&dir) {
        Ok(iter) => iter
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("hosts-") && n.ends_with(".bak"))
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    files.sort();
    files
}

pub fn create_backup(
    data_dir: &Path,
    hosts_content: &str,
    keep: usize,
) -> Result<Option<PathBuf>, String> {
    if hosts_content.trim().is_empty() {
        return Ok(None);
    }
    let dir = backups_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建备份目录：{e}"))?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut path = dir.join(format!("hosts-{millis:013}.bak"));
    let mut suffix = 1u32;
    while path.exists() {
        path = dir.join(format!("hosts-{millis:013}-{suffix}.bak"));
        suffix += 1;
    }
    fs::write(&path, hosts_content.as_bytes()).map_err(|e| format!("写入备份失败：{e}"))?;
    let keep = keep.max(1);
    let backups = list_backups(data_dir);
    if backups.len() > keep {
        for old in &backups[..backups.len() - keep] {
            let _ = fs::remove_file(old);
        }
    }
    Ok(Some(path))
}

fn is_permission_denied(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        // ERROR_ACCESS_DENIED = 5
        if err.raw_os_error() == Some(5) {
            return true;
        }
    }
    false
}

fn try_direct_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().write(true).open(path)?;
    file.set_len(0)?;
    file.write_all(bytes)?;
    file.flush()?;
    let _ = file.sync_all();
    Ok(())
}

/// Write the merged hosts file. Falls back to a UAC-elevated helper process
/// when the current process cannot open the system hosts file for writing.
pub fn write_hosts(path: &Path, data_dir: &Path, desired: &str) -> Result<(), String> {
    let bytes = desired.as_bytes();
    match try_direct_write(path, bytes) {
        Ok(()) => Ok(()),
        Err(err) if is_permission_denied(&err) => {
            #[cfg(windows)]
            {
                let payload = data_dir.join("elevated-hosts.pending");
                fs::create_dir_all(data_dir).map_err(|e| format!("无法创建数据目录：{e}"))?;
                fs::write(&payload, bytes).map_err(|e| format!("无法准备提权写入：{e}"))?;
                let result = crate::platform::run_elevated_apply(&payload, path);
                let _ = fs::remove_file(&payload);
                result
            }
            #[cfg(not(windows))]
            {
                let _ = data_dir;
                Err(format!(
                    "没有权限写入 {}，请以管理员身份运行后重试（{err}）",
                    path.display()
                ))
            }
        }
        Err(err) => Err(format!("写入系统 Hosts 失败：{err}")),
    }
}

/// Entry point for `SwitchHostsNative --elevated-apply <payload> <hosts>`.
pub fn elevated_apply_from_args(payload: &Path, hosts: &Path) -> Result<(), String> {
    let allowed = hosts_path();
    let a = hosts.to_string_lossy().replace('/', "\\").trim_start_matches("\\\\?\\").to_lowercase();
    let b = allowed.to_string_lossy().replace('/', "\\").trim_start_matches("\\\\?\\").to_lowercase();
    if a != b {
        return Err("拒绝写入非系统 Hosts 路径".into());
    }
    let meta = fs::metadata(payload).map_err(|e| format!("读取待写入内容失败：{e}"))?;
    if meta.len() > 5 * 1024 * 1024 {
        return Err("待写入内容过大".into());
    }
    let bytes = fs::read(payload).map_err(|e| format!("读取待写入内容失败：{e}"))?;
    fs::write(hosts, &bytes).map_err(|e| format!("写入系统 Hosts 失败：{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Copyright\r\n127.0.0.1 localhost\r\n\r\n# --- SWITCHHOSTS_CONTENT_START ---\r\n\r\n10.0.0.1 a.test\r\n10.0.0.2 b.test\r\n";

    #[test]
    fn extracts_base_and_managed_content() {
        assert_eq!(extract_base(SAMPLE), "# Copyright\n127.0.0.1 localhost");
        assert_eq!(
            extract_managed(SAMPLE).as_deref(),
            Some("10.0.0.1 a.test\n10.0.0.2 b.test")
        );
        let base = "# only base\n127.0.0.1 x\n";
        assert_eq!(extract_base(base), "# only base\n127.0.0.1 x");
        assert_eq!(extract_managed(base), None);
    }

    #[test]
    fn merges_and_roundtrips() {
        let base = extract_base(SAMPLE);
        let contents = vec![
            "10.0.0.1 a.test".to_string(),
            "10.0.0.2 b.test\n".to_string(),
        ];
        let merged = merge_hosts(&base, &contents);
        assert_eq!(
            merged,
            "# Copyright\n127.0.0.1 localhost\n\n# --- SWITCHHOSTS_CONTENT_START ---\n\n10.0.0.1 a.test\n\n10.0.0.2 b.test\n"
        );
        assert_eq!(extract_base(&merged), base);
        assert_eq!(
            extract_managed(&merged).as_deref(),
            Some("10.0.0.1 a.test\n\n10.0.0.2 b.test")
        );
    }

    #[test]
    fn disabling_everything_removes_managed_section() {
        let base = extract_base(SAMPLE);
        assert_eq!(
            merge_hosts(&base, &[]),
            "# Copyright\n127.0.0.1 localhost\n"
        );
        assert_eq!(extract_managed(&merge_hosts(&base, &[])), None);
    }

    #[test]
    fn utf16_decoding_works() {
        let bytes = [0xFF, 0xFE, b'a', 0, b'\n', 0, 0x2D, 0x4E];
        assert_eq!(decode_hosts_bytes(&bytes), "a\n中");
    }

    #[test]
    fn backups_are_pruned() {
        let dir = std::env::temp_dir().join(format!("swh-backup-test-{}", crate::model::new_id()));
        for i in 0..4 {
            create_backup(&dir, &format!("entry {i}\n"), 2).unwrap();
        }
        let backups = list_backups(&dir);
        assert_eq!(backups.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
