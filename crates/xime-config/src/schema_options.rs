//! 方案选项（`switches:`）的读取与 patch 写入。
//!
//! ## 为什么读要走 librime
//!
//! 一个开关的「当前默认值」由五层叠加决定（librime 官方顺序）：
//!
//! ```text
//! <id>.custom.yaml (switches/@N/reset)
//!   → 子方案 __patch
//!   → <id>.schema.yaml (reset，可能来自 __include 的父方案)
//!   → user.yaml (var/option)
//!   → 0
//! ```
//!
//! 这套合并 librime 在**部署**时已经做完（`AutoPatchConfigPlugin`），产物落在
//! `<user>/build/`。所以读取走 [`librime::Config::open_schema`] 拿生效视图即可，
//! 不需要自己解析 YAML、也不用实现优先级链。
//!
//! ## 为什么写要走文本外科
//!
//! `<id>.custom.yaml` 是用户的文件，里面可能有注释、缩进风格、以及别的 patch
//! 键（用户自己加的）。整份 `serde_yaml` 重排会把这些全丢掉，所以只在
//! `patch:` 块里按行增删 `switches/@N/reset`，其余字节原样保留。
//!
//! 唯一的例外是「嵌套写法」`patch: {switches: {@0: {reset: 1}}}`：那种结构没法
//! 按行定位，先归一化成扁平键（此时会重排该文件一次），之后继续走外科。

use std::path::{Path, PathBuf};

use crate::rime_deploy::{get_data_dirs, init_rime_deployer};
use librime::Config;

/// 一个方案开关。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaSwitch {
    /// 在 `switches:` 列表里的位置——patch 用 `switches/@index/reset` 寻址。
    ///
    /// 注意这个下标是**合并后**列表的下标：`__include` 继承、`switches/+` 追加
    /// 都在部署时结算完，所以对继承来的开关按本下标写 patch 是准的。
    pub index: usize,
    /// rime 里的选项名，如 `ascii_mode` / `zh_trad`。
    pub name: String,
    /// 方案写的默认值；`None` 表示没写（语义上等同 0）。
    pub reset: Option<i32>,
    /// `states:` 原文，UI 直接拿来当标签（方案自己写的名字最准，不用内置字典）。
    pub states: Vec<String>,
}

impl SchemaSwitch {
    /// 生效的默认值：没写 `reset` 的按 0 处理（与 librime 一致）。
    pub fn effective_reset(&self) -> i32 {
        self.reset.unwrap_or(0)
    }

    /// 可选状态数。`states` 少于 2 项时按两态处理（开关）。
    pub fn state_count(&self) -> usize {
        self.states.len().max(2)
    }

    /// 是不是一个普通开关（两态）。
    pub fn is_toggle(&self) -> bool {
        self.state_count() <= 2
    }

    /// `state_index` 对应的标签：优先用方案写的 `states`，没有就退回选项名。
    pub fn label_at(&self, state_index: i32) -> String {
        let idx = state_index.max(0) as usize;
        self.states
            .get(idx)
            .cloned()
            .unwrap_or_else(|| self.name.clone())
    }
}

/// 方案选项的读取结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SchemaOptions {
    /// 已部署，可以编辑。
    Ready {
        schema_id: String,
        schema_name: Option<String>,
        switches: Vec<SchemaSwitch>,
    },
    /// 没有部署产物：`build/<id>.schema.yaml` 不存在。
    ///
    /// 必须和「方案没有开关」区分开——librime 在未部署时打开配置会**静默返回空**
    /// （返回值仍是成功），不判这一条的话界面会假装这个方案没有开关。
    #[default]
    NotDeployed,
}

impl SchemaOptions {
    pub fn switches(&self) -> &[SchemaSwitch] {
        match self {
            Self::Ready { switches, .. } => switches,
            Self::NotDeployed => &[],
        }
    }
}

/// 读取方案选项。
///
/// `Err` 只表示「读失败了」（方案不存在 / librime 未初始化），
/// 「没部署」是 `Ok(SchemaOptions::NotDeployed)`。
pub fn load_schema_options(schema_id: &str) -> Result<SchemaOptions, String> {
    init_rime_deployer()?;
    let config = Config::open_schema(schema_id).map_err(|e| format!("打开方案配置失败: {e}"))?;

    let schema_name = config.get_string("schema/name");
    let count = config.list_len("switches");
    // 判「没部署」而不是「没开关」：部署产物的根节点一定非空（schema/name、
    // engine 等都在），空配置只可能是没产物。
    if schema_name.is_none() && config.is_empty() {
        return Ok(SchemaOptions::NotDeployed);
    }

    let mut switches = Vec::with_capacity(count);
    for index in 0..count {
        let base = format!("switches/@{index}");
        let Some(name) = config.get_string(&format!("{base}/name")) else {
            // 极少数方案会直接写 `options: [...]` 单选组，没有 name；v1 不展示。
            continue;
        };
        let states = read_states(&config, &format!("{base}/states"));
        switches.push(SchemaSwitch {
            index,
            name,
            reset: config.get_int(&format!("{base}/reset")),
            states,
        });
    }

    Ok(SchemaOptions::Ready {
        schema_id: schema_id.to_string(),
        schema_name,
        switches,
    })
}

fn read_states(config: &Config, key: &str) -> Vec<String> {
    let count = config.list_len(key);
    (0..count)
        .map_while(|i| config.get_string(&format!("{key}/@{i}")))
        .collect()
}

/// `<id>.custom.yaml` 的路径。
pub fn custom_path_at(user_dir: &Path, schema_id: &str) -> PathBuf {
    user_dir.join(format!("{schema_id}.custom.yaml"))
}

/// 往 `<stem>.custom.yaml` 的 `patch:` 块里写一批扁平键，其余字节原样保留。
///
/// 键用 rime patch 的斜杠路径写法（`menu/page_size`、`translator/spelling_hints`），
/// 一个键一个标量值。同一套文本外科也服务于「选项」页之外的参数，所以函数签名按
/// 「文件 stem + 键值对」来，不绑定 switches。
///
/// 返回是否真的改了文件（内容没变就不写，免得白白触发一次部署）。
pub fn write_patch_values(
    user_dir: &Path,
    stem: &str,
    updates: &[(&str, String)],
) -> Result<bool, String> {
    if updates.is_empty() {
        return Ok(false);
    }
    let path = user_dir.join(format!("{stem}.custom.yaml"));
    let original = std::fs::read_to_string(&path).unwrap_or_default();
    let mut text = normalize_patch(&original)?;
    for (key, value) in updates {
        text = set_patch_scalar(&text, key, value);
    }
    if text == original {
        return Ok(false);
    }
    crate::atomic_write(&path, text.as_bytes()).map_err(|e| format!("写入配置失败: {e}"))?;
    ensure_newer_than_last_build(user_dir, &path);
    Ok(true)
}

/// 删掉 `patch:` 块里的一批键。
///
/// 删空后必须把文件一起删掉：留一个空的 `patch:` 时 librime 的部署**不会**把值
/// 还原成方案默认（见 `clear_switch_resets` 里的实测说明），文件不存在才走
/// 「没有 patch」这条路径。
pub fn clear_patch_values(user_dir: &Path, stem: &str, keys: &[&str]) -> Result<bool, String> {
    let path = user_dir.join(format!("{stem}.custom.yaml"));
    let Ok(original) = std::fs::read_to_string(&path) else {
        return Ok(false);
    };
    let mut text = normalize_patch(&original)?;
    for key in keys {
        text = remove_patch_scalar(&text, key);
    }
    if text == original {
        return Ok(false);
    }
    if nothing_left(&text) {
        std::fs::remove_file(&path).map_err(|e| format!("删除配置失败: {e}"))?;
        return Ok(true);
    }
    crate::atomic_write(&path, text.as_bytes()).map_err(|e| format!("写入配置失败: {e}"))?;
    ensure_newer_than_last_build(user_dir, &path);
    Ok(true)
}

/// 把 `path` 的 mtime 顶到「上次构建时间」之后，保证下一次部署一定会重编。
///
/// librime 判断要不要重新部署用的是**秒级** mtime 比较
/// （`deployment_tasks.cc` 的 `DetectModifications`：
/// `last_modified > user.yaml var/last_build_time`）。于是同一秒内「写配置 →
/// 部署」会被判成「没改」，部署直接跳过——用户点「应用」看着成功，实际没生效。
/// 连点两次「应用」、或者改完立刻应用，都会踩到。
///
/// 这里在写完之后把 mtime 抬到 `last_build_time + 1`，凑够那一秒。
fn ensure_newer_than_last_build(user_dir: &Path, path: &Path) {
    let Some(last_build) = read_last_build_time(user_dir) else {
        return;
    };
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    let Ok(modified) = meta.modified() else {
        return;
    };
    let mtime = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if mtime > last_build {
        return;
    }
    let bumped = std::time::UNIX_EPOCH + std::time::Duration::from_secs((last_build + 1) as u64);
    if let Ok(file) = std::fs::File::options().write(true).open(path) {
        let _ = file.set_times(std::fs::FileTimes::new().set_modified(bumped));
    }
}

/// 读 `user.yaml` 里的 `var/last_build_time`（librime 自己写的部署时间戳）。
fn read_last_build_time(user_dir: &Path) -> Option<i64> {
    let raw = std::fs::read_to_string(user_dir.join("user.yaml")).ok()?;
    let doc: serde_yaml::Value = serde_yaml::from_str(&raw).ok()?;
    doc.get("var")?.get("last_build_time")?.as_i64()
}

/// 把若干 `switches/@N/reset` 写进 `<id>.custom.yaml` 的 `patch:`。
///
/// 返回是否真的改动了文件（内容相同则不动，避免无谓地触发部署）。
pub fn write_switch_resets(
    user_dir: &Path,
    schema_id: &str,
    updates: &[(usize, i32)],
) -> Result<bool, String> {
    if updates.is_empty() {
        return Ok(false);
    }
    let pairs: Vec<(String, String)> = updates
        .iter()
        .map(|(index, reset)| (format!("switches/@{index}/reset"), reset.to_string()))
        .collect();
    let refs: Vec<(&str, String)> = pairs
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    write_patch_values(user_dir, schema_id, &refs)
}

/// 删掉某一个开关的 patch（= 这个开关恢复方案自带的默认值）。
///
/// 返回是否真的改动了文件。
pub fn clear_switch_reset(user_dir: &Path, schema_id: &str, index: usize) -> Result<bool, String> {
    let path = custom_path_at(user_dir, schema_id);
    let Ok(original) = std::fs::read_to_string(&path) else {
        return Ok(false);
    };
    let text = normalize_patch(&original)?;
    let text = remove_patch_scalar(&text, &format!("switches/@{index}/reset"));
    if text == original {
        return Ok(false);
    }
    if nothing_left(&text) {
        std::fs::remove_file(&path).map_err(|e| format!("删除配置失败: {e}"))?;
        return Ok(true);
    }
    crate::atomic_write(&path, text.as_bytes()).map_err(|e| format!("写入配置失败: {e}"))?;
    ensure_newer_than_last_build(user_dir, &path);
    Ok(true)
}

/// 清掉本工具写入的全部 `switches/@N/reset`（= 所有开关恢复方案默认）。
///
/// 返回是否真的改动了文件。
pub fn clear_switch_resets(user_dir: &Path, schema_id: &str) -> Result<bool, String> {
    let path = custom_path_at(user_dir, schema_id);
    let Ok(original) = std::fs::read_to_string(&path) else {
        return Ok(false);
    };
    let mut text = normalize_patch(&original)?;
    for index in 0..64 {
        text = remove_patch_scalar(&text, &format!("switches/@{index}/reset"));
    }
    if text == original {
        return Ok(false);
    }
    // patch 清空后必须把文件删掉，不能留一个空的 `patch:`：
    // 留着空 patch 时 librime 的部署**不会**把 switches 还原（实测：`patch:` 为
    // null 的 custom 文件存在时，重建出来的 switches 仍带着上一次的 reset）；
    // 文件不存在才走「没有 patch」这条路径。
    if nothing_left(&text) {
        std::fs::remove_file(&path).map_err(|e| format!("删除配置失败: {e}"))?;
        return Ok(true);
    }
    crate::atomic_write(&path, text.as_bytes()).map_err(|e| format!("写入配置失败: {e}"))?;
    ensure_newer_than_last_build(user_dir, &path);
    Ok(true)
}

/// 去掉 `patch:` 之后文件里是否已经没有任何内容（只剩注释/空行也算空）。
fn nothing_left(text: &str) -> bool {
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(text) else {
        return false;
    };
    match doc {
        serde_yaml::Value::Null => true,
        serde_yaml::Value::Mapping(map) => map.iter().all(|(key, value)| {
            key.as_str() == Some("patch")
                && (value.is_null() || value.as_mapping().map(|m| m.is_empty()).unwrap_or(false))
        }),
        _ => false,
    }
}

// ---- patch 文本外科 ----

/// 把嵌套写法 `patch: {switches: {@0: {reset: n}}}` 归一化成扁平键。
///
/// 扁平写法（本项目写的格式）原样返回，一个字节都不动。
fn normalize_patch(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(text.to_string());
    }
    // 只有真的存在嵌套 `patch.switches` 映射时才需要重写，先廉价地看一眼。
    if !mentions_nested_switches(text) {
        return Ok(text.to_string());
    }
    let mut doc: serde_yaml::Value =
        serde_yaml::from_str(text).map_err(|e| format!("custom 文件不是合法 YAML: {e}"))?;
    let Some(patch) = doc
        .as_mapping_mut()
        .and_then(|m| m.get_mut(serde_yaml::Value::String("patch".into())))
        .and_then(|p| p.as_mapping_mut())
    else {
        return Ok(text.to_string());
    };
    let Some(nested) = patch
        .remove(serde_yaml::Value::String("switches".into()))
        .and_then(|v| v.as_mapping().cloned())
    else {
        return Ok(text.to_string());
    };
    for (key, value) in nested {
        let Some(selector) = key.as_str().map(str::to_string).or_else(|| {
            key.as_i64()
                .map(|n| n.to_string())
                .or_else(|| key.as_u64().map(|n| n.to_string()))
        }) else {
            continue;
        };
        let Some(reset) = value
            .as_mapping()
            .and_then(|m| m.get(serde_yaml::Value::String("reset".into())))
            .and_then(|v| v.as_i64())
        else {
            continue;
        };
        let flat = if selector.starts_with('@') {
            format!("switches/{selector}/reset")
        } else {
            format!("switches/@{selector}/reset")
        };
        patch.insert(
            serde_yaml::Value::String(flat),
            serde_yaml::Value::Number(reset.into()),
        );
    }
    serde_yaml::to_string(&doc).map_err(|e| format!("重写 custom 文件失败: {e}"))
}

/// 廉价判断：文件里有没有 `switches:` 出现在 `patch:` 块内（嵌套写法）。
fn mentions_nested_switches(text: &str) -> bool {
    let mut in_patch = false;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed == "patch:" {
            in_patch = true;
            continue;
        }
        if !in_patch {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') && !line.trim().is_empty() {
            in_patch = false;
            continue;
        }
        if key_of_line(line.trim()).as_deref() == Some("switches") {
            return true;
        }
    }
    false
}

/// 取一行 `key: value` 的 key（去掉可能存在的引号）。不是 key 行时返回 `None`。
fn key_of_line(trimmed: &str) -> Option<String> {
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
        return None;
    }
    let (key, _) = trimmed.split_once(':')?;
    let key = key.trim();
    let key = key
        .strip_prefix('"')
        .and_then(|k| k.strip_suffix('"'))
        .or_else(|| key.strip_prefix('\'').and_then(|k| k.strip_suffix('\'')))
        .unwrap_or(key);
    Some(key.to_string())
}

/// `patch:` 块的行范围 `[start, end)`（`start` 是 `patch:` 的下一行）。
fn patch_block_range(lines: &[&str]) -> Option<(usize, usize)> {
    let start = lines.iter().position(|l| l.trim_end() == "patch:")? + 1;
    let end = lines[start..]
        .iter()
        .position(|l| {
            let trimmed = l.trim_end();
            !trimmed.is_empty() && !l.starts_with(' ') && !l.starts_with('\t')
        })
        .map(|offset| start + offset)
        .unwrap_or(lines.len());
    Some((start, end))
}

/// 设置（或插入）`patch:` 块里的一个标量键，其余行原样保留。
fn set_patch_scalar(text: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();

    if let Some((start, end)) = patch_block_range(&refs) {
        if let Some(pos) =
            (start..end).find(|&i| key_of_line(lines[i].trim()).as_deref() == Some(key))
        {
            let indent = leading_ws(&lines[pos]);
            lines[pos] = format!("{indent}{key}: {value}");
            return join_lines(&lines);
        }
        let indent = (start..end)
            .find(|&i| !lines[i].trim().is_empty() && !lines[i].trim().starts_with('#'))
            .map(|i| leading_ws(&lines[i]))
            .unwrap_or_else(|| "  ".to_string());
        lines.insert(end, format!("{indent}{key}: {value}"));
        return join_lines(&lines);
    }

    // 没有 `patch:` 块：补一个（放在文件末尾，空行分隔）。
    if !text.is_empty() && !text.ends_with('\n') {
        lines.push(String::new());
    }
    if !text.trim().is_empty() {
        lines.push(String::new());
    }
    lines.push("patch:".to_string());
    lines.push(format!("  {key}: {value}"));
    join_lines(&lines)
}

/// 删除 `patch:` 块里的一个标量键。找不到时原样返回。
fn remove_patch_scalar(text: &str, key: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let Some((start, end)) = patch_block_range(&refs) else {
        return text.to_string();
    };
    if let Some(pos) = (start..end).find(|&i| key_of_line(lines[i].trim()).as_deref() == Some(key))
    {
        lines.remove(pos);
        return join_lines(&lines);
    }
    text.to_string()
}

fn leading_ws(line: &str) -> String {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn join_lines(lines: &[String]) -> String {
    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// 当前用户目录（`set_rime_paths` 之后就是真实安装目录）。
pub fn user_dir() -> PathBuf {
    get_data_dirs().1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_creates_patch_block_when_missing() {
        let out = set_patch_scalar("", "switches/@0/reset", "1");
        assert_eq!(out, "patch:\n  switches/@0/reset: 1\n");
    }

    #[test]
    fn set_keeps_other_keys_and_comments() {
        let text =
            "# 我的定制\npatch:\n  # 候选数量\n  menu/page_size: 7\n  switches/@0/reset: 0\n";
        let out = set_patch_scalar(text, "switches/@0/reset", "1");
        assert_eq!(
            out,
            "# 我的定制\npatch:\n  # 候选数量\n  menu/page_size: 7\n  switches/@0/reset: 1\n"
        );
    }

    #[test]
    fn set_replaces_quoted_key_kept_by_custom_settings() {
        let text = "customization:\n  generator: xime\npatch:\n  \"switches/@1/reset\": 0\n";
        let out = set_patch_scalar(text, "switches/@1/reset", "1");
        assert_eq!(
            out,
            "customization:\n  generator: xime\npatch:\n  switches/@1/reset: 1\n"
        );
    }

    #[test]
    fn set_appends_inside_patch_before_next_section() {
        let text = "patch:\n  menu/page_size: 7\nschema:\n  name: x\n";
        let out = set_patch_scalar(text, "switches/@1/reset", "1");
        assert_eq!(
            out,
            "patch:\n  menu/page_size: 7\n  switches/@1/reset: 1\nschema:\n  name: x\n"
        );
    }

    #[test]
    fn remove_deletes_only_target_line() {
        let text = "patch:\n  switches/@0/reset: 1\n  menu/page_size: 7\n";
        let out = remove_patch_scalar(text, "switches/@0/reset");
        assert_eq!(out, "patch:\n  menu/page_size: 7\n");
    }

    #[test]
    fn remove_missing_key_is_noop() {
        let text = "patch:\n  menu/page_size: 7\n";
        assert_eq!(remove_patch_scalar(text, "switches/@0/reset"), text);
    }

    #[test]
    fn normalize_flattens_nested_switches() {
        let text = "patch:\n  switches:\n    '@0':\n      reset: 1\n  menu/page_size: 7\n";
        let out = normalize_patch(text).unwrap();
        assert!(out.contains("switches/@0/reset: 1"), "{out}");
        assert!(!out.contains("'@0'"), "{out}");
        assert!(out.contains("menu/page_size: 7"), "{out}");
    }

    #[test]
    fn normalize_leaves_flat_file_untouched() {
        let text = "# 注释\npatch:\n  switches/@0/reset: 1\n";
        assert_eq!(normalize_patch(text).unwrap(), text);
    }

    #[test]
    fn nothing_left_recognises_empty_patch_only() {
        assert!(nothing_left("patch:\n"));
        assert!(nothing_left("# 只剩注释\npatch:\n"));
        assert!(nothing_left(""));
        assert!(!nothing_left("patch:\n  menu/page_size: 7\n"));
        assert!(!nothing_left("customization:\n  generator: xime\npatch:\n"));
    }

    #[test]
    fn clear_deletes_file_when_patch_becomes_empty() {
        let dir = std::env::temp_dir().join(format!("xime_clear_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = custom_path_at(&dir, "demo");
        std::fs::write(&path, "patch:\n  switches/@0/reset: 1\n").unwrap();
        assert!(clear_switch_resets(&dir, "demo").unwrap());
        assert!(!path.exists(), "patch 清空后应删除文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_keeps_unrelated_patch_entries() {
        let dir = std::env::temp_dir().join(format!("xime_clear2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = custom_path_at(&dir, "demo");
        std::fs::write(
            &path,
            "patch:\n  switches/@0/reset: 1\n  menu/page_size: 7\n",
        )
        .unwrap();
        assert!(clear_switch_resets(&dir, "demo").unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "patch:\n  menu/page_size: 7\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nested_detection_ignores_other_sections() {
        let text = "switches:\n  - name: ascii_mode\npatch:\n  menu/page_size: 7\n";
        assert!(!mentions_nested_switches(text));
    }

    #[test]
    fn label_falls_back_to_option_name() {
        let switch = SchemaSwitch {
            index: 0,
            name: "ascii_mode".into(),
            reset: None,
            states: vec![],
        };
        assert_eq!(switch.label_at(0), "ascii_mode");
        assert_eq!(switch.effective_reset(), 0);
        assert!(switch.is_toggle());
    }

    #[test]
    fn three_state_switch_is_not_a_toggle() {
        let switch = SchemaSwitch {
            index: 0,
            name: "zh_hant".into(),
            reset: Some(1),
            states: vec!["简体".into(), "繁体".into(), "香港".into()],
        };
        assert!(!switch.is_toggle());
        assert_eq!(switch.label_at(2), "香港");
    }
}
