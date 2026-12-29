use std::time::Duration;

const USER_AGENT: &str = "SwitchHostsNative/0.1.0";
const MAX_REMOTE_BYTES: usize = 5 * 1024 * 1024;

fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent(USER_AGENT)
        .build();
    config.into()
}

fn format_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::StatusCode(code) => format!("服务器返回 HTTP {code}"),
        ureq::Error::HostNotFound => "无法解析域名".into(),
        ureq::Error::Timeout(_) => "请求超时".into(),
        other => format!("网络错误：{other}"),
    }
}

pub fn validate_url(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("请输入 URL".into());
    }
    if input.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL 中不能包含空白字符".into());
    }
    let url = if input.contains("://") {
        input.to_string()
    } else {
        format!("https://{input}")
    };
    let lower = url.to_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("仅支持 http:// 或 https:// 地址".into());
    }
    if url.len() > 2048 {
        return Err("URL 过长".into());
    }
    Ok(url)
}

pub fn derive_name(input_name: &str, url: &str) -> String {
    let name = input_name.trim();
    if !name.is_empty() {
        return name.chars().take(64).collect();
    }
    let without_scheme = url.split("://").nth(1).unwrap_or(url);
    let without_fragment = without_scheme.split('#').next().unwrap_or(without_scheme);
    let without_query = without_fragment.split('?').next().unwrap_or(without_fragment);
    let mut segments = without_query.split('/');
    let host = segments.next().unwrap_or("").trim();
    let last = segments
        .filter(|s| !s.trim().is_empty())
        .last()
        .unwrap_or("")
        .trim();
    let stem = match last.rsplit_once('.') {
        Some((s, ext)) if !s.is_empty() && ext.len() <= 6 => s,
        _ => last,
    };
    let candidate = if !stem.is_empty() && stem.chars().count() <= 48 {
        stem
    } else {
        host
    };
    let cleaned: String = candidate
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "远程规则".into()
    } else {
        cleaned.chars().take(64).collect()
    }
}

pub fn fetch_text(url: &str) -> Result<String, String> {
    let url = validate_url(url)?;
    let mut response = agent()
        .get(&url)
        .header("Accept", "text/plain, */*;q=0.8")
        .call()
        .map_err(format_error)?;
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("读取远程内容失败：{e}"))?;
    if text.len() > MAX_REMOTE_BYTES {
        return Err("远程文件超过 5 MB 限制".into());
    }
    if text.contains('\0') {
        return Err("远程内容不是有效的文本文件".into());
    }
    let text = text.trim_start_matches('\u{feff}');
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation_and_names() {
        assert_eq!(validate_url("example.com/hosts.txt").unwrap(), "https://example.com/hosts.txt");
        assert!(validate_url("ftp://example.com/a").is_err());
        assert!(validate_url("  ").is_err());
        assert_eq!(derive_name("", "https://example.com/rules/github.hosts?x=1"), "github");
        assert_eq!(derive_name("", "https://example.com/"), "example.com");
        assert_eq!(derive_name("  我的规则 ", "https://example.com/a"), "我的规则");
    }
}
