use crate::model::{Group, Scheme, Store};
use serde_json::Value;

/// Parse our native backup JSON (the same structure as switches.json).
/// Returns Ok(None) when the text is not in that format, so the caller
/// can fall back to plain hosts-file import.
pub fn parse_native(text: &str) -> Result<Option<(Vec<Scheme>, Vec<Group>, Vec<Scheme>)>, String> {
    // Not JSON at all -> not our format; let the caller treat it as hosts text.
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let Some(obj) = value.as_object() else {
        return Ok(None);
    };
    if !obj.contains_key("schemes") {
        return Ok(None);
    }
    let store: Store = match serde_json::from_value(value) {
        Ok(store) => store,
        Err(e) => return Err(format!("备份文件结构无效：{e}")),
    };
    Ok(Some((store.schemes, store.groups, store.trash)))
}

/// Export the full store (schemes + groups + trash) as native-format JSON,
/// preserving the folder structure.
pub fn export_native_json(store: &Store) -> String {
    serde_json::to_string_pretty(store).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SYSTEM_ID;

    fn sample_store() -> Store {
        let mut store = Store::default();
        store.groups.push(Group {
            id: "g1".into(),
            name: "公司环境".into(),
            expanded: true,
        });
        let mut s1 = Scheme::new("cooper", "10.0.0.1 cooper.test");
        s1.enabled = true;
        s1.group_id = Some("g1".into());
        let mut s2 = Scheme::new("独立", "10.0.0.2 solo.test");
        s2.enabled = false;
        let mut dropped = Scheme::new("废弃", "10.0.0.3 dropped.test");
        dropped.enabled = false;
        store.schemes.push(s1);
        store.schemes.push(s2);
        store.trash.push(dropped);
        store.settings.selected_id = Some(SYSTEM_ID.into());
        store
    }

    #[test]
    fn native_roundtrip_preserves_groups() {
        let store = sample_store();
        let json = export_native_json(&store);
        let (schemes, groups, trash) = parse_native(&json).unwrap().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "公司环境");
        assert!(groups[0].expanded);
        assert_eq!(schemes.len(), 2);
        assert_eq!(schemes[0].group_id.as_deref(), Some("g1"));
        assert!(schemes[0].enabled);
        assert_eq!(schemes[0].content, "10.0.0.1 cooper.test");
        assert_eq!(schemes[1].group_id, None);
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].name, "废弃");
    }

    #[test]
    fn rejects_other_json() {
        assert!(parse_native("{\"other\": 1}").unwrap().is_none());
        assert!(parse_native("not json").unwrap().is_none());
        assert!(parse_native("{\"data\": {\"list\": {\"tree\": []}}}").unwrap().is_none());
    }
}
