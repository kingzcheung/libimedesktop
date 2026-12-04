//! 方案参数：开关之外的几个常用生效值。
//!
//! 「选项」页的开关（`switches`）只覆盖「会话内可切换的选项」。rime 还有一批
//! **不是开关、但用户经常要改**的参数，参考 rime-desktop 的「通用」页挑了四个：
//!
//! | 参数 | 读哪（已部署） | 写哪 |
//! |---|---|---|
//! | 每页候选数 | `<方案>/menu/page_size` | `<方案>.custom.yaml` |
//! | 候选词拼音提示 | `<方案>/translator/spelling_hints` | `<方案>.custom.yaml` |
//! | 数字后标点直出 | `<方案>/punctuator/digit_separator_action` | `<方案>.custom.yaml` |
//! | 方案选单快捷键 | `default/switcher/hotkeys` | `default.custom.yaml` |
//!
//! 前三个是**方案级**（不同方案可以不一样），最后一个 `switcher` 是全局组件，
//! 写在方案里没人读，只能落到 `default.custom.yaml`。
//!
//! 读取仍然走已部署配置（与 `schema_options` 同一套理由）：部署产物才是
//! `__include` / `__patch` / `<方案>.custom.yaml` 合并后的生效视图。
//! `digit_separator_action` 的取值见 librime `punctuator.cc`：`commit` = 直出，
//! 其他值（默认）不直出。

use std::path::Path;

use crate::rime_deploy::init_rime_deployer;
use crate::schema_options::{clear_patch_values, write_patch_values};
use librime::Config;

/// 全局配置在 rime 里的「文件名 stem」。
pub const GLOBAL_CONFIG_STEM: &str = "default";

/// 方案参数的生效值。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SchemaParams {
    /// 每页候选数（`menu/page_size`）。
    pub page_size: Option<i32>,
    /// 拼音提示的字符数上限（`translator/spelling_hints`），0 或缺省 = 不显示。
    pub spelling_hints: Option<i32>,
    /// 是否「数字后标点直出」（`punctuator/digit_separator_action == commit`）。
    /// `None` = 方案没配这个键（librime 按不直出处理）。
    pub digit_separator_commit: Option<bool>,
    /// 方案选单快捷键（`switcher/hotkeys`，全局）。
    pub switcher_hotkeys: Vec<String>,
    /// 修饰键行为（`ascii_composer/*`，全局）。
    pub modifiers: ModifierSettings,
    /// 一组「标量参数」的生效值，按 [`TUNABLE_PARAMS`] 的顺序。
    ///
    /// 只放进方案真的声明了的键：方案没写 `enable_user_dict` 时界面不显示这一项，
    /// 免得让用户以为自己改了会生效（实际读的是 librime 的内置默认）。
    pub tunables: Vec<(&'static str, ParamValue)>,
}

/// 一个「标量参数」的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    Bool,
    Int,
    Float,
}

/// 「选项」页可调的标量参数表（键、类型）。顺序即界面顺序。
///
/// 只收**方案级、标量、语义稳定**的项：列表类（`preedit_format`、`key_binder/bindings`）
/// 与路径类（`dictionary`、`user_dict`）不适合按行改 patch，见 DECISIONS D44。
pub const TUNABLE_PARAMS: &[(&str, ParamKind)] = &[
    ("translator/enable_user_dict", ParamKind::Bool),
    ("translator/enable_sentence", ParamKind::Bool),
    ("translator/enable_completion", ParamKind::Bool),
    ("translator/enable_word_completion", ParamKind::Bool),
    ("translator/always_show_comments", ParamKind::Bool),
    ("translator/initial_quality", ParamKind::Float),
    ("speller/max_code_length", ParamKind::Int),
    ("speller/auto_select", ParamKind::Bool),
];

/// 一个标量参数的值。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamValue {
    Bool(bool),
    Int(i64),
    Float(f64),
}

impl ParamValue {
    /// 写进 patch 的文本形式（YAML 标量）。
    pub fn to_patch_text(self) -> String {
        match self {
            Self::Bool(value) => if value { "true" } else { "false" }.to_string(),
            Self::Int(value) => value.to_string(),
            // `1.2` 这类值保持一位小数就够；用 `{}` 会丢成 `1`。
            Self::Float(value) => format!("{value}"),
        }
    }

    pub fn kind(self) -> ParamKind {
        match self {
            Self::Bool(_) => ParamKind::Bool,
            Self::Int(_) => ParamKind::Int,
            Self::Float(_) => ParamKind::Float,
        }
    }
}

/// 修饰键相关配置（全局 `default.yaml` 的 `ascii_composer` 段）。
///
/// 取值来自 librime `ascii_composer.cc`：`inline_ascii` / `commit_text` /
/// `commit_code` / `clear` / `set_ascii_mode` / `unset_ascii_mode`，其他值一律
/// 按 `noop` 处理。`good_old_caps_lock` 是布尔：开着时 Caps Lock 保持系统原有的
/// 大小写行为，不拿来切中英文。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModifierSettings {
    pub good_old_caps_lock: Option<bool>,
    pub caps_lock: Option<String>,
    pub shift_l: Option<String>,
    pub shift_r: Option<String>,
    pub control_l: Option<String>,
    pub control_r: Option<String>,
}

impl ModifierSettings {
    pub fn is_empty(&self) -> bool {
        self.good_old_caps_lock.is_none()
            && self.caps_lock.is_none()
            && self.shift_l.is_none()
            && self.shift_r.is_none()
            && self.control_l.is_none()
            && self.control_r.is_none()
    }

    /// `(配置键, 动作)` 列表——写 patch 与清 patch 共用，保证两边键名不分叉。
    fn slots(&self) -> [(&'static str, Option<&String>); 5] {
        [
            ("ascii_composer/switch_key/Caps_Lock", self.caps_lock.as_ref()),
            ("ascii_composer/switch_key/Shift_L", self.shift_l.as_ref()),
            ("ascii_composer/switch_key/Shift_R", self.shift_r.as_ref()),
            (
                "ascii_composer/switch_key/Control_L",
                self.control_l.as_ref(),
            ),
            (
                "ascii_composer/switch_key/Control_R",
                self.control_r.as_ref(),
            ),
        ]
    }
}

/// 修饰键里所有可能被写过的键名（清 patch 用）。
pub const MODIFIER_KEYS: [&str; 6] = [
    "ascii_composer/good_old_caps_lock",
    "ascii_composer/switch_key/Caps_Lock",
    "ascii_composer/switch_key/Shift_L",
    "ascii_composer/switch_key/Shift_R",
    "ascii_composer/switch_key/Control_L",
    "ascii_composer/switch_key/Control_R",
];

impl SchemaParams {
    /// 拼音提示是否开启。
    pub fn spelling_hints_enabled(&self) -> bool {
        self.spelling_hints.unwrap_or(0) > 0
    }

    /// 数字后标点是否直出。
    pub fn digit_separator_enabled(&self) -> bool {
        self.digit_separator_commit.unwrap_or(false)
    }

    /// 快捷键的单行展示（逗号分隔）。
    pub fn hotkeys_text(&self) -> String {
        self.switcher_hotkeys.join(", ")
    }
}

/// 一次「应用」要写下去的改动；`None` 表示这一项没动。
///
/// 只写改动项是刻意的：没动的键不写进 patch，方案作者日后改了默认值才不会被
/// 我们留下的旧 patch 压住（与 `switches` 的处理一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaParamsPatch {
    pub page_size: Option<i32>,
    pub spelling_hints: Option<i32>,
    /// `Some(true)` = 直出；`Some(false)` = 显式写 `noop`（方案原值可能就是 commit）。
    pub digit_separator_commit: Option<bool>,
    /// `None` = 不改；`Some(list)` = 覆盖全局快捷键列表。
    pub switcher_hotkeys: Option<Vec<String>>,
    /// 修饰键行为（全局 `ascii_composer/*`）。
    pub modifiers: ModifierSettings,
    /// 标量参数（键 → 已格式化的 patch 文本）。
    pub tunables: Vec<(&'static str, String)>,
}

impl SchemaParamsPatch {
    pub fn is_empty(&self) -> bool {
        self.page_size.is_none()
            && self.spelling_hints.is_none()
            && self.digit_separator_commit.is_none()
            && self.switcher_hotkeys.is_none()
            && self.modifiers.is_empty()
            && self.tunables.is_empty()
    }
}

/// 读某个方案的参数（读的是已部署配置）。
pub fn load_schema_params(schema_id: &str) -> Result<SchemaParams, String> {
    init_rime_deployer()?;
    let schema = Config::open_schema(schema_id).map_err(|e| format!("打开方案配置失败: {e}"))?;
    // 全局配置（`switcher` / `ascii_composer`）读不到时不能让整页失败：
    // 快捷键、修饰键退回空值，方案级参数照常显示。
    let global = Config::open_deployed(GLOBAL_CONFIG_STEM).ok();

    Ok(SchemaParams {
        page_size: schema.get_int("menu/page_size"),
        spelling_hints: schema.get_int("translator/spelling_hints"),
        digit_separator_commit: schema
            .get_string("punctuator/digit_separator_action")
            .map(|action| action == "commit"),
        switcher_hotkeys: global
            .as_ref()
            .map(read_global_hotkeys)
            .unwrap_or_default(),
        modifiers: global
            .map(|config| read_modifier_settings(&config))
            .unwrap_or_default(),
        tunables: read_tunables(&schema),
    })
}

fn read_global_hotkeys(config: &Config) -> Vec<String> {
    let count = config.list_len("switcher/hotkeys");
    (0..count)
        .map_while(|index| config.get_string(&format!("switcher/hotkeys/@{index}")))
        .collect()
}

/// 把改动写进对应的 custom 文件。返回是否有文件被改动。
pub fn write_schema_params(
    user_dir: &Path,
    schema_id: &str,
    patch: &SchemaParamsPatch,
) -> Result<bool, String> {
    let mut schema_updates: Vec<(&str, String)> = Vec::new();
    if let Some(page_size) = patch.page_size {
        schema_updates.push(("menu/page_size", page_size.to_string()));
    }
    if let Some(hints) = patch.spelling_hints {
        schema_updates.push(("translator/spelling_hints", hints.to_string()));
    }
    if let Some(commit) = patch.digit_separator_commit {
        let action = if commit { "commit" } else { "noop" };
        schema_updates.push(("punctuator/digit_separator_action", action.to_string()));
    }
    for (key, value) in &patch.tunables {
        schema_updates.push((key, value.clone()));
    }
    let mut changed = write_patch_values(user_dir, schema_id, &schema_updates)?;

    let mut global_updates: Vec<(&str, String)> = Vec::new();
    if let Some(hotkeys) = &patch.switcher_hotkeys {
        global_updates.push(("switcher/hotkeys", flow_sequence(hotkeys)));
    }
    global_updates.extend(modifier_updates(&patch.modifiers));
    changed |= write_patch_values(user_dir, GLOBAL_CONFIG_STEM, &global_updates)?;
    Ok(changed)
}

/// 只读方案选单快捷键（`switcher/hotkeys`，全局）。
pub fn load_switcher_hotkeys() -> Result<Vec<String>, String> {
    init_rime_deployer()?;
    let config = Config::open_deployed(GLOBAL_CONFIG_STEM)
        .map_err(|e| format!("打开全局配置失败: {e}"))?;
    Ok(read_global_hotkeys(&config))
}

/// 只写方案选单快捷键（快捷键页用）。
pub fn write_switcher_hotkeys(user_dir: &Path, hotkeys: &[String]) -> Result<bool, String> {
    write_patch_values(
        user_dir,
        GLOBAL_CONFIG_STEM,
        &[("switcher/hotkeys", flow_sequence(hotkeys))],
    )
}

/// 清掉方案选单快捷键的 patch（恢复全局默认）。
pub fn clear_switcher_hotkeys(user_dir: &Path) -> Result<bool, String> {
    clear_patch_values(user_dir, GLOBAL_CONFIG_STEM, &["switcher/hotkeys"])
}

/// 只读修饰键（快捷键页用；不碰方案级参数，因此不需要方案 id）。
pub fn load_modifier_settings() -> Result<ModifierSettings, String> {
    init_rime_deployer()?;
    let config = Config::open_deployed(GLOBAL_CONFIG_STEM)
        .map_err(|e| format!("打开全局配置失败: {e}"))?;
    Ok(read_modifier_settings(&config))
}

/// 只写修饰键（快捷键页用）。
pub fn write_modifier_settings(
    user_dir: &Path,
    patch: &ModifierSettings,
) -> Result<bool, String> {
    let updates = modifier_updates(patch);
    write_patch_values(user_dir, GLOBAL_CONFIG_STEM, &updates)
}

/// 清掉修饰键的 patch（快捷键页的「恢复默认」）。
pub fn clear_modifier_settings(user_dir: &Path) -> Result<bool, String> {
    clear_patch_values(user_dir, GLOBAL_CONFIG_STEM, &MODIFIER_KEYS)
}

/// `ModifierSettings` → patch 键值对（None = 这一项没改，不写）。
fn modifier_updates(patch: &ModifierSettings) -> Vec<(&'static str, String)> {
    let mut updates: Vec<(&'static str, String)> = Vec::new();
    if let Some(keep) = patch.good_old_caps_lock {
        updates.push((
            "ascii_composer/good_old_caps_lock",
            if keep { "true" } else { "false" }.to_string(),
        ));
    }
    for (key, action) in patch.slots() {
        if let Some(action) = action {
            updates.push((key, action.clone()));
        }
    }
    updates
}

fn read_modifier_settings(config: &Config) -> ModifierSettings {
    ModifierSettings {
        good_old_caps_lock: config.get_bool("ascii_composer/good_old_caps_lock"),
        caps_lock: config.get_string("ascii_composer/switch_key/Caps_Lock"),
        shift_l: config.get_string("ascii_composer/switch_key/Shift_L"),
        shift_r: config.get_string("ascii_composer/switch_key/Shift_R"),
        control_l: config.get_string("ascii_composer/switch_key/Control_L"),
        control_r: config.get_string("ascii_composer/switch_key/Control_R"),
    }
}

/// 读方案里声明了的标量参数（没声明的直接跳过，界面就不显示）。
fn read_tunables(config: &Config) -> Vec<(&'static str, ParamValue)> {
    TUNABLE_PARAMS
        .iter()
        .filter_map(|(key, kind)| {
            let value = match kind {
                ParamKind::Bool => config.get_bool(key).map(ParamValue::Bool),
                ParamKind::Int => config.get_int(key).map(|v| ParamValue::Int(v as i64)),
                ParamKind::Float => config.get_double(key).map(ParamValue::Float),
            }?;
            Some((*key, value))
        })
        .collect()
}

/// 清掉本工具写过的方案参数（= 全部回到方案/全局自带的默认值）。
pub fn clear_schema_params(user_dir: &Path, schema_id: &str) -> Result<bool, String> {
    let mut schema_keys = vec![
        "menu/page_size",
        "translator/spelling_hints",
        "punctuator/digit_separator_action",
    ];
    schema_keys.extend(TUNABLE_PARAMS.iter().map(|(key, _)| *key));
    let mut changed = clear_patch_values(user_dir, schema_id, &schema_keys)?;
    let mut global_keys = MODIFIER_KEYS.to_vec();
    global_keys.push("switcher/hotkeys");
    changed |= clear_patch_values(user_dir, GLOBAL_CONFIG_STEM, &global_keys)?;
    Ok(changed)
}

/// `["F4", "Control+0"]` —— patch 里写列表的语法。
///
/// 走 YAML flow 写法而不是块写法：`set_patch_scalar` 是按「一个键一行」插的，
/// 块写法的续行（`- F4`）没法插在键的同一行。
fn flow_sequence(items: &[String]) -> String {
    let quoted: Vec<String> = items
        .iter()
        .map(|item| format!("\"{}\"", item.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    format!("[{}]", quoted.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_sequence_quotes_items() {
        assert_eq!(
            flow_sequence(&["F4".to_string(), "Control+0".to_string()]),
            "[\"F4\", \"Control+0\"]"
        );
    }

    #[test]
    fn defaults_are_off() {
        let params = SchemaParams::default();
        assert!(!params.spelling_hints_enabled());
        assert!(!params.digit_separator_enabled());
        assert!(params.hotkeys_text().is_empty());
    }

    #[test]
    fn patch_is_empty_only_without_changes() {
        assert!(SchemaParamsPatch::default().is_empty());
        assert!(!SchemaParamsPatch {
            page_size: Some(7),
            ..Default::default()
        }
        .is_empty());
    }

    #[test]
    fn write_then_clear_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "xime-params-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let patch = SchemaParamsPatch {
            page_size: Some(7),
            spelling_hints: Some(0),
            digit_separator_commit: Some(true),
            switcher_hotkeys: Some(vec!["F4".to_string()]),
            ..Default::default()
        };
        assert!(write_schema_params(&dir, "rime_ice", &patch).unwrap());

        let schema = std::fs::read_to_string(dir.join("rime_ice.custom.yaml")).unwrap();
        assert!(schema.contains("menu/page_size: 7"), "{schema}");
        assert!(schema.contains("translator/spelling_hints: 0"), "{schema}");
        assert!(
            schema.contains("punctuator/digit_separator_action: commit"),
            "{schema}"
        );
        let global = std::fs::read_to_string(dir.join("default.custom.yaml")).unwrap();
        assert!(global.contains("switcher/hotkeys: [\"F4\"]"), "{global}");

        assert!(clear_schema_params(&dir, "rime_ice").unwrap());
        // 删空后文件本身也要删掉（留空 patch 会挡住默认值还原）。
        assert!(!dir.join("rime_ice.custom.yaml").exists());
        assert!(!dir.join("default.custom.yaml").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_modifier_keys_to_global_patch() {
        let dir = std::env::temp_dir().join(format!(
            "xime-modifiers-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let patch = SchemaParamsPatch {
            modifiers: ModifierSettings {
                good_old_caps_lock: Some(false),
                caps_lock: Some("commit_code".to_string()),
                shift_l: Some("commit_text".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(write_schema_params(&dir, "rime_ice", &patch).unwrap());

        let global = std::fs::read_to_string(dir.join("default.custom.yaml")).unwrap();
        // 布尔要写成 YAML 的 true/false，不能被引号包成字符串。
        assert!(
            global.contains("ascii_composer/good_old_caps_lock: false"),
            "{global}"
        );
        assert!(
            global.contains("ascii_composer/switch_key/Caps_Lock: commit_code"),
            "{global}"
        );
        assert!(
            global.contains("ascii_composer/switch_key/Shift_L: commit_text"),
            "{global}"
        );
        // 没设置的键不能出现（否则会把方案/全局的默认值压住）。
        assert!(!global.contains("Control_L"), "{global}");

        assert!(clear_schema_params(&dir, "rime_ice").unwrap());
        assert!(!dir.join("default.custom.yaml").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn param_value_formats_like_yaml() {
        assert_eq!(ParamValue::Bool(true).to_patch_text(), "true");
        assert_eq!(ParamValue::Bool(false).to_patch_text(), "false");
        assert_eq!(ParamValue::Int(4).to_patch_text(), "4");
        // 浮点不能写成 `1`，否则 patched 回去会被当成整数（librime 仍接受，
        // 但用户再打开会看到 1 而不是 1.2）。
        assert_eq!(ParamValue::Float(1.2).to_patch_text(), "1.2");
        assert_eq!(ParamValue::Float(1.0).to_patch_text(), "1");
    }

    #[test]
    fn tunable_patch_writes_and_clears() {
        let dir = std::env::temp_dir().join(format!(
            "xime-tunables-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let patch = SchemaParamsPatch {
            tunables: vec![
                ("translator/enable_user_dict", "false".to_string()),
                ("speller/max_code_length", "5".to_string()),
            ],
            ..Default::default()
        };
        assert!(write_schema_params(&dir, "rime_ice", &patch).unwrap());
        let text = std::fs::read_to_string(dir.join("rime_ice.custom.yaml")).unwrap();
        assert!(text.contains("translator/enable_user_dict: false"), "{text}");
        assert!(text.contains("speller/max_code_length: 5"), "{text}");

        assert!(clear_schema_params(&dir, "rime_ice").unwrap());
        assert!(!dir.join("rime_ice.custom.yaml").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_other_patch_entries() {
        let dir = std::env::temp_dir().join(format!(
            "xime-params-keep-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("default.custom.yaml"),
            "patch:\n  menu/page_size: 9   # 用户自己写的\n",
        )
        .unwrap();

        clear_schema_params(&dir, "rime_ice").unwrap();
        // 没有命中键 → 文件原样保留，用户的配置不能因为「恢复默认」被删。
        let text = std::fs::read_to_string(dir.join("default.custom.yaml")).unwrap();
        assert!(text.contains("menu/page_size: 9"), "{text}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
