//! 端到端：真实部署一个方案，然后读 `switches` / 写 patch / 再部署 / 再读。
//!
//! 标 `#[ignore]`：会真的调 librime 部署（要几秒），且要求 `DYLD_LIBRARY_PATH`
//! 指向 librime。手动跑：
//!
//! ```text
//! DYLD_LIBRARY_PATH=<librime>/dist/lib \
//!   cargo test -p xime-config --test schema_options_e2e -- --ignored --test-threads=1
//! ```
//!
//! 它守的是整条链上最容易错的三件事：
//! 1. 未部署时读到的是「没部署」而不是「没开关」；
//! 2. 读到的 `reset` 是部署合并后的生效值（含 `<id>.custom.yaml` 的 patch）；
//! 3. 写 patch → 部署 → 读回，值真的变了。

use xime_config::schema_options::{
    clear_switch_resets, custom_path_at, load_schema_options, write_switch_resets, SchemaOptions,
};

const SCHEMA: &str = "\
schema:
  schema_id: demo_wb
  name: 演示五笔
  version: \"1.0\"
switches:
  - name: ascii_mode
    reset: 0
    states: [ 中文, 英文 ]
  - name: full_shape
    states: [ 半角, 全角 ]
  - name: zh_trad
    reset: 0
    states: [ 简体, 繁体, 香港 ]
engine:
  processors:
    - ascii_composer
    - speller
    - selector
  segmentors:
    - abc_segmentor
  translators:
    - table_translator
speller:
  alphabet: \"abcdefghijklmnopqrstuvwxyz\"
translator:
  dictionary: demo_wb
";

const DICT: &str = "---\nname: demo_wb\nversion: \"1.0\"\nsort: by_weight\n\
                     columns:\n  - text\n  - code\n  - weight\n...\n\n中\tkhk\t1\n";

#[test]
#[ignore = "真实 librime 部署，手动跑"]
fn deploy_read_patch_deploy_read() {
    let root = std::env::temp_dir().join(format!("xime_schema_options_e2e_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    std::fs::write(
        root.join("default.yaml"),
        "config_version: \"1.0\"\nschema_list:\n  - schema: demo_wb\n",
    )
    .unwrap();
    std::fs::write(root.join("demo_wb.schema.yaml"), SCHEMA).unwrap();
    std::fs::write(root.join("demo_wb.dict.yaml"), DICT).unwrap();

    // 这个测试是进程里唯一的注入者。
    xime_config::set_rime_paths(xime_config::RimePaths {
        shared_data_dir: root.clone(),
        user_data_dir: root.clone(),
    })
    .unwrap();

    // ---- 1. 部署前：必须是 NotDeployed，不能是「没有开关」----
    match load_schema_options("demo_wb") {
        Ok(SchemaOptions::NotDeployed) => {}
        other => panic!("部署前应当报未部署，实际 {other:?}"),
    }

    // ---- 2. 部署后：读到三个开关，states 来自方案原文 ----
    xime_config::deploy_all().expect("首次部署");
    let options = load_schema_options("demo_wb").expect("读取方案选项");
    let SchemaOptions::Ready {
        schema_name,
        switches,
        ..
    } = &options
    else {
        panic!("部署后应当可读，实际 {options:?}");
    };
    assert_eq!(schema_name.as_deref(), Some("演示五笔"));
    assert_eq!(switches.len(), 3, "三个开关都要读到: {switches:?}");
    assert_eq!(switches[0].name, "ascii_mode");
    assert_eq!(switches[0].effective_reset(), 0);
    assert_eq!(switches[0].states, ["中文", "英文"]);
    // 方案里没写 reset 的开关：生效值按 0 处理，但仍要能区分「没写」。
    assert_eq!(switches[1].name, "full_shape");
    assert_eq!(switches[1].reset, None);
    assert_eq!(switches[1].effective_reset(), 0);
    // 三态开关不能被当成开关渲染。
    assert!(!switches[2].is_toggle());
    assert_eq!(switches[2].label_at(2), "香港");

    // ---- 3. 写 patch → 部署 → 读回，值变了 ----
    let changed = write_switch_resets(&root, "demo_wb", &[(1, 1), (2, 2)]).expect("写 patch");
    assert!(changed, "首次写入应当改动文件");
    let written = std::fs::read_to_string(custom_path_at(&root, "demo_wb")).unwrap();
    assert!(
        written.contains("switches/@1/reset: 1") && written.contains("switches/@2/reset: 2"),
        "patch 应写进 user 目录的 custom 文件: {written}"
    );

    // 幂等：同样的值再写一次不该改文件（避免无谓地触发部署）。
    assert!(!write_switch_resets(&root, "demo_wb", &[(1, 1), (2, 2)]).expect("重复写"));

    xime_config::deploy_all().expect("二次部署");
    let after = load_schema_options("demo_wb").expect("重读");
    let switches = match &after {
        SchemaOptions::Ready { switches, .. } => switches.clone(),
        other => panic!("重读应当可读，实际 {other:?}"),
    };
    assert_eq!(switches[1].effective_reset(), 1, "patch 没生效");
    assert_eq!(switches[2].effective_reset(), 2, "三态开关按索引写也应生效");

    // ---- 4. 恢复默认 → 部署 → 回到方案自带的值 ----
    assert!(clear_switch_resets(&root, "demo_wb").expect("清除 patch"));
    xime_config::deploy_all().expect("三次部署");
    let built = std::fs::read_to_string(root.join("build/demo_wb.schema.yaml")).unwrap_or_default();
    let restored = load_schema_options("demo_wb").expect("恢复后重读");
    let switches = match &restored {
        SchemaOptions::Ready { switches, .. } => switches.clone(),
        other => panic!("恢复后应当可读，实际 {other:?}"),
    };
    assert_eq!(switches[1].effective_reset(), 0, "没恢复成方案默认值");
    assert_eq!(switches[2].effective_reset(), 0);

    let _ = std::fs::remove_dir_all(&root);
}
