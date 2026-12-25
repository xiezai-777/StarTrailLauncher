//! 纯函数辅助：格式化、CF JSON 字段解析、版本筛选；供界面与单测复用。

use serde_json::Value;
use startrail_core::constants::PLACEHOLDER_CF_KEY;
use startrail_core::http::UrlParts;
use startrail_core::model::{
    LoaderType, ModrinthVersion, TaskKind, TaskStatus, VersionManifest, VersionManifestEntry,
};

pub fn format_bytes(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let v = bytes as f64;
    if v < K {
        format!("{bytes} B")
    } else if v < K * K {
        format!("{:.1} KiB", v / K)
    } else if v < K * K * K {
        format!("{:.1} MiB", v / (K * K))
    } else {
        format!("{:.2} GiB", v / (K * K * K))
    }
}

pub fn format_time_ms(ms: u64) -> String {
    if ms == 0 {
        return "—".into();
    }
    let secs = ms / 1000;
    // 不引入 chrono：用 UTC 日历换算，界面仅显示日期时间。
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02} UTC")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

pub fn loader_label(loader: LoaderType) -> &'static str {
    match loader {
        LoaderType::Vanilla => "官方原版",
        LoaderType::Fabric => "Fabric",
        LoaderType::Forge => "Forge",
        LoaderType::NeoForge => "NeoForge",
    }
}

pub fn task_status_label(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Queued => "排队中",
        TaskStatus::Running => "进行中",
        TaskStatus::Done => "已完成",
        TaskStatus::Error => "失败",
        TaskStatus::Cancelled => "已取消",
    }
}

pub fn task_kind_label(k: TaskKind) -> &'static str {
    match k {
        TaskKind::Version => "版本",
        TaskKind::Asset => "资源",
        TaskKind::Library => "依赖库",
        TaskKind::Mod => "模组",
        TaskKind::Modpack => "整合包",
        TaskKind::Installer => "安装器",
        TaskKind::Java => "Java",
    }
}

pub fn base_mc_version(version_id: &str) -> String {
    let stripped = version_id
        .replace("fabric-", "")
        .replace("neoforge-", "")
        .replace("forge-", "");
    stripped.split('-').next().unwrap_or("").to_owned()
}

pub fn filter_manifest(manifest: &VersionManifest, kind: &str, query: &str) -> Vec<VersionManifestEntry> {
    let q = query.trim().to_ascii_lowercase();
    manifest
        .versions
        .iter()
        .filter(|v| kind == "all" || v.release_type == kind)
        .filter(|v| q.is_empty() || v.id.to_ascii_lowercase().contains(&q))
        .take(200)
        .cloned()
        .collect()
}

pub fn cf_str(map: &std::collections::BTreeMap<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned()
}

pub fn cf_u64(map: &std::collections::BTreeMap<String, Value>, key: &str) -> u64 {
    map.get(key)
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0)
}

pub fn cf_strings(map: &std::collections::BTreeMap<String, Value>, key: &str) -> Vec<String> {
    map.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

pub fn cf_key_is_placeholder(key: &str) -> bool {
    let t = key.trim();
    t.is_empty() || t == PLACEHOLDER_CF_KEY || t.starts_with("YOUR_") || t.len() < 8
}

pub fn cf_class_id(class: &str) -> u32 {
    match class {
        "mods" => 6,
        "resourcepacks" => 12,
        "shaderpacks" => 6552,
        "modpacks" => 4471,
        _ => 6,
    }
}

pub fn json_str(map: &Value, key: &str) -> String {
    map.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned()
}

pub fn json_u64(map: &Value, key: &str) -> u64 {
    map.get(key)
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0)
}

/// Modrinth 搜索结果单条展示字段；缺字段时回退到 slug / project_id，不伪造数据。
pub fn modrinth_hit_title(hit: &Value) -> String {
    for key in ["title", "name", "slug", "project_id"] {
        let s = json_str(hit, key);
        if !s.is_empty() {
            return s;
        }
    }
    "未命名项目".into()
}

pub fn modrinth_hit_project_id(hit: &Value) -> String {
    for key in ["project_id", "id", "slug"] {
        let s = json_str(hit, key);
        if !s.is_empty() {
            return s;
        }
    }
    String::new()
}

/// 本地按实际兼容字段过滤版本；版本未提供字段时不过滤（由核心 API 决定真实性）。
pub fn modrinth_version_compatible(
    v: &ModrinthVersion,
    game_version: &str,
    loader: &str,
) -> bool {
    let gv = game_version.trim();
    if !gv.is_empty()
        && !v.game_versions.is_empty()
        && !v.game_versions.iter().any(|x| x.eq_ignore_ascii_case(gv))
    {
        return false;
    }
    let ld = loader.trim();
    if !ld.is_empty()
        && ld != "vanilla"
        && !v.loaders.is_empty()
        && !v.loaders.iter().any(|x| x.eq_ignore_ascii_case(ld))
    {
        return false;
    }
    true
}

/// 仅接受官方 CurseForge CDN 的 HTTPS（443）下载地址，不带凭据或 API key 参数。
pub fn cf_download_url_is_valid(raw: &str) -> bool {
    let Ok(parts) = UrlParts::parse(raw) else { return false; };
    if parts.scheme != "https" || parts.port != 443 || parts.is_loopback() {
        return false;
    }
    let host = parts.host.as_str();
    if !["media.forgecdn.net", "edge.forgecdn.net"]
        .iter()
        .any(|h| host.eq_ignore_ascii_case(h))
    {
        return false;
    }
    let q = parts.path_and_query.split('?').nth(1).unwrap_or("").to_ascii_lowercase();
    !["api_key", "apikey", "key=", "token="].iter().any(|k| q.contains(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_and_time_format() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MiB");
        assert_eq!(format_time_ms(0), "—");
        assert_eq!(format_time_ms(1_700_000_000_000), "2023-11-14 22:13:20 UTC");
    }

    #[test]
    fn manifest_filter_works() {
        let m = VersionManifest {
            versions: vec![
                VersionManifestEntry { id: "1.21.4".into(), release_type: "release".into(), ..Default::default() },
                VersionManifestEntry { id: "24w45a".into(), release_type: "snapshot".into(), ..Default::default() },
                VersionManifestEntry { id: "1.20.1".into(), release_type: "release".into(), ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(filter_manifest(&m, "release", "1.2").len(), 2);
        assert_eq!(filter_manifest(&m, "snapshot", "").len(), 1);
        assert_eq!(filter_manifest(&m, "all", "24w").len(), 1);
    }

    #[test]
    fn cf_helpers_and_placeholder() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("id".into(), Value::from(42u64));
        map.insert("name".into(), Value::from("JEI"));
        map.insert("downloadCount".into(), Value::from(987_654u64));
        assert_eq!(cf_u64(&map, "id"), 42);
        assert_eq!(cf_str(&map, "name"), "JEI");
        assert!(cf_key_is_placeholder(PLACEHOLDER_CF_KEY));
        assert!(cf_key_is_placeholder("YOUR_KEY_123456"));
        assert!(!cf_key_is_placeholder("real-key-12345678"));
        assert_eq!(cf_class_id("mods"), 6);
    }

    #[test]
    fn base_version_extraction() {
        assert_eq!(base_mc_version("fabric-1.20.1-0.16.0"), "1.20.1");
        assert_eq!(base_mc_version("1.21.4"), "1.21.4");
    }

    #[test]
    fn modrinth_hit_parsing_handles_missing_fields() {
        let full = serde_json::json!({
            "project_id": "jei", "title": "JEI", "description": "Item inspector",
            "author": "mezz", "downloads": 123456u64
        });
        assert_eq!(modrinth_hit_title(&full), "JEI");
        assert_eq!(modrinth_hit_project_id(&full), "jei");
        assert_eq!(json_str(&full, "author"), "mezz");
        assert_eq!(json_u64(&full, "downloads"), 123456);

        let sparse = serde_json::json!({"slug": "sparse-pack", "downloads": "42"});
        assert_eq!(modrinth_hit_title(&sparse), "sparse-pack");
        assert_eq!(modrinth_hit_project_id(&sparse), "sparse-pack");
        assert_eq!(json_str(&sparse, "description"), "");
        assert_eq!(json_str(&sparse, "author"), "");
        assert_eq!(json_u64(&sparse, "downloads"), 42);

        assert_eq!(modrinth_hit_title(&Value::Null), "未命名项目");
        assert_eq!(modrinth_hit_project_id(&Value::Null), "");
    }

    #[test]
    fn modrinth_version_compat_filter() {
        let v = ModrinthVersion {
            game_versions: vec!["1.20.1".into()],
            loaders: vec!["fabric".into()],
            ..Default::default()
        };
        assert!(modrinth_version_compatible(&v, "1.20.1", "fabric"));
        assert!(!modrinth_version_compatible(&v, "1.21.4", "fabric"));
        assert!(!modrinth_version_compatible(&v, "1.20.1", "forge"));
        let unknown = ModrinthVersion::default();
        assert!(modrinth_version_compatible(&unknown, "1.21.4", "forge"));
    }

    #[test]
    fn cf_download_url_policy_rejects_non_official_or_insecure() {
        assert!(cf_download_url_is_valid("https://media.forgecdn.net/files/1/2/a.jar"));
        assert!(cf_download_url_is_valid("https://edge.forgecdn.net/files/1/2/a.jar"));
        assert!(!cf_download_url_is_valid(""));
        assert!(!cf_download_url_is_valid("http://media.forgecdn.net/files/1/2/a.jar"));
        assert!(!cf_download_url_is_valid("https://example.com/a.jar"));
        assert!(!cf_download_url_is_valid("https://media.forgecdn.net:8443/a.jar"));
        assert!(!cf_download_url_is_valid("https://media.forgecdn.net/a.jar?api_key=secret"));
        assert!(!cf_download_url_is_valid("https://user@edge.forgecdn.net/a.jar"));
    }
}
