//! 方案词表（只读）读取 —— 设置页「输入方案 → 方案词表」。
//!
//! 与「用户词典」（可编辑、有频率）不同，方案词表就是随方案分发的码表文件，
//! 属于方案本身：这里**只读**，不提供编辑/删除/导入。
//!
//! ## 为什么不走宿主回调
//!
//! 这个页面原本靠宿主进程（Windows 的 winxime-server）通过 IPC 回传词条。
//! macOS 的输入法跑在 IMK 进程里、设置程序没有本地服务端口，没有任何东西会
//! 响应那条回调 —— 页面因此永远显示「读取失败」。词表是纯文件解析，设置程序
//! 自己就能读，不需要引擎参与，所以这里实现一份平台无关的读取器：
//! 宿主回调存在时仍优先用它（Windows 行为不变），没有才走本地解析。
//!
//! ## 解析规则
//!
//! 码表都是 rime 用户目录下的 `<name>.dict.yaml`，主表由方案的
//! `<schema_id>.schema.yaml` 里 `translator.dictionary`（文本里第一个
//! `dictionary:` 键）指定。一本「方案词表」往往是**一组文件**：主码表 + 它
//! `import_tables:` 递归引入的子码表 + 方案 `translator.packs` 声明的附加码表，
//! 所以按 BFS 顺序拼接。码表文本分元信息段与正文段（单独一行 `...` 分隔），
//! 只有正文段是词条（`词  码  [权重]`）；权重列没有「频率」语义，`commits` 恒为 0。
//!
//! 进程内保留最近读的一本作为缓存：搜索框每敲一个字都会调用，主码表动辄几 MB、
//! 几十万条，反复读盘解析不可接受。签名（文件名 + 长度 + mtime）不变就直接复用。

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

/// 一次回传的最大词条数（与 Windows 端 `MAX_DICT_ENTRIES` 一致）。
pub const MAX_DICT_ENTRIES: usize = 500;

/// 一条方案词表词条（方案词表没有频率概念，`commits` 恒为 0）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaDictEntry {
    pub word: String,
    pub code: String,
    /// 恒为 0，保留字段是为了与用户词典的条目结构对齐。
    pub commits: i32,
}

/// 一次方案词表读取的结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchemaDictRead {
    /// 方案主码表名。
    pub dict_name: String,
    /// 实际读入的码表名（主表在前）。
    pub tables: Vec<String>,
    /// 声明了但文件不存在的码表名（供 UI 提示，不算错误）。
    pub missing: Vec<String>,
    /// 读入的词条总数（不受关键词过滤与条数上限影响）。
    pub total: i32,
    /// 关键词命中数（未受条数上限影响）。
    pub matched: i32,
    /// 过滤后回传的词条（最多 [`MAX_DICT_ENTRIES`] 条）。
    pub entries: Vec<SchemaDictEntry>,
}

/// 码表文本的解析结果。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CodeTable {
    /// 正文段的词条：`(词, 码)`，第三列权重忽略。
    pub entries: Vec<(String, String)>,
    /// 元信息段声明的子码表名（`import_tables`，保序去重）。
    pub import_tables: Vec<String>,
}

/// 解析码表文本（纯函数）。
pub fn parse_code_table_text(text: &str) -> CodeTable {
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut in_data = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if !in_data {
            if line.trim() == "..." {
                in_data = true;
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut columns = trimmed.split([' ', '\t']).filter(|c| !c.is_empty());
        let Some(word) = columns.next() else { continue };
        let Some(code) = columns.next() else {
            continue;
        };
        entries.push((word.to_string(), code.to_string()));
    }
    CodeTable {
        entries,
        import_tables: parse_import_tables(text),
    }
}

/// 解析 `import_tables` 声明（只扫第一个单独一行 `...` 之前的部分）。
pub fn parse_import_tables(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_block = false;
    for line in text.lines().take_while(|line| line.trim() != "...") {
        let trimmed = line.trim();
        if in_block {
            // 块状列表里夹着注释和空行是常态（rime-ice 就是这样，第一个条目后面
            // 紧跟一行 `# - cn_dicts/41448 # 大字表（按需启用）`）。把它们当成
            // 列表结束会只读到第一个子码表——实测表现为「2 本、8k 条」。
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some(item) = trimmed.strip_prefix('-') else {
                break;
            };
            push_unique(&mut out, strip_quotes(strip_comment(item)));
            continue;
        }
        let Some(rest) = key_value(trimmed, "import_tables:") else {
            continue;
        };
        if let (Some(open), Some(close)) = (rest.find('['), rest.rfind(']')) {
            if close > open {
                for item in rest[open + 1..close].split(',') {
                    push_unique(&mut out, strip_quotes(strip_comment(item)));
                }
            }
            continue;
        }
        in_block = true;
    }
    out
}

/// 解析方案 `translator.packs`（YAML 列表里的标量名，顺序保留）。
pub fn parse_packs(schema_text: &str) -> Vec<String> {
    let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(schema_text) else {
        return Vec::new();
    };
    value
        .get("translator")
        .and_then(|translator| translator.get("packs"))
        .and_then(|packs| packs.as_sequence())
        .map(|list| list.iter().filter_map(yaml_scalar).collect())
        .unwrap_or_default()
}

/// 解析方案主码表名：文本里**第一个** `dictionary:` 键的值（解析不到用 `schema_id`）。
pub fn resolve_dict_name(schema_text: &str, schema_id: &str) -> String {
    for line in schema_text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        let Some(rest) = key_value(trimmed, "dictionary:") else {
            continue;
        };
        let name = dict_name_charset(strip_quotes(rest));
        if !name.is_empty() {
            return name;
        }
    }
    schema_id.to_string()
}

fn key_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut from = 0usize;
    while let Some(offset) = line[from..].find(key) {
        let start = from + offset;
        let prev_is_identifier = line[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !prev_is_identifier {
            return Some(&line[start + key.len()..]);
        }
        from = start + key.len();
    }
    None
}

/// 去掉行内 `# 注释`（引号内的 `#` 不算注释）。
///
/// 码表的 `import_tables` 里有大量这种写法：
///
/// ```text
/// import_tables:
///   - cn_dicts/8105     # 字表
/// ```
///
/// 不剥掉的话码表名会变成 `cn_dicts/8105     # 字表`，文件当然找不到——实测里
/// 表现为「只读到主表、missing 里全是带注释的名字」。
fn strip_comment(text: &str) -> &str {
    let mut quote: Option<char> = None;
    for (index, ch) in text.char_indices() {
        match ch {
            '\'' | '"' => match quote {
                Some(active) if active == ch => quote = None,
                None => quote = Some(ch),
                _ => {}
            },
            '#' if quote.is_none() => return text[..index].trim_end(),
            _ => {}
        }
    }
    text
}

fn strip_quotes(text: &str) -> &str {
    let text = text.trim();
    let bytes = text.as_bytes();
    if bytes.len() >= 2 {
        let (first, last) = (bytes[0], bytes[bytes.len() - 1]);
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return text[1..text.len() - 1].trim();
        }
    }
    text
}

fn dict_name_charset(text: &str) -> String {
    text.trim()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect()
}

fn yaml_scalar(value: &serde_yaml::Value) -> Option<String> {
    match value {
        serde_yaml::Value::String(text) => Some(text.clone()),
        serde_yaml::Value::Number(number) => Some(number.to_string()),
        serde_yaml::Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn push_unique(out: &mut Vec<String>, name: &str) {
    let name = name.trim();
    if name.is_empty() || out.iter().any(|existing| existing == name) {
        return;
    }
    out.push(name.to_string());
}

/// 文件签名：`None` = 不存在，`Some((长度, mtime 纳秒))`。
type FileStamp = Option<(u64, i64)>;

fn stamp_of(path: &Path) -> FileStamp {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|delta| delta.as_nanos() as i64)
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

struct Cache {
    dict_name: String,
    packs: Vec<String>,
    tables: Vec<String>,
    missing: Vec<String>,
    total: i32,
    entries: Vec<SchemaDictEntry>,
    stamps: Vec<(String, FileStamp)>,
}

impl Cache {
    fn matches(&self, rime_dir: &Path) -> bool {
        self.stamps
            .iter()
            .all(|(name, stamp)| stamp_of(&rime_dir.join(format!("{name}.dict.yaml"))) == *stamp)
    }
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// 读取某方案的词表词条（主码表 + `import_tables` 递归 + `translator.packs`），
/// 按关键词过滤并截断。
///
/// 只读、不修改任何文件；**主码表**缺失才是 `Err`，其余缺失只记进 `missing`。
pub fn read_schema_dict(
    rime_dir: &Path,
    schema_id: &str,
    query: &str,
) -> Result<SchemaDictRead, String> {
    let schema_id = schema_id.trim();
    if schema_id.is_empty() {
        return Err("方案 id 为空，无法读取方案词表".to_string());
    }

    // 方案 yaml 很小（KB 级），每次重读：主码表名与 packs 都来自它。
    let schema_text = std::fs::read_to_string(rime_dir.join(format!("{schema_id}.schema.yaml")))
        .unwrap_or_default();
    let dict_name = resolve_dict_name(&schema_text, schema_id);
    let packs = parse_packs(&schema_text);

    {
        let cache = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = cache.as_ref() {
            if cached.dict_name == dict_name && cached.packs == packs && cached.matches(rime_dir) {
                return Ok(finish_read(
                    &cached.dict_name,
                    &cached.tables,
                    &cached.missing,
                    cached.total,
                    &cached.entries,
                    query,
                ));
            }
        }
    }

    let mut stamps: Vec<(String, FileStamp)> = Vec::new();
    let traversal = traverse(&dict_name, &packs, |name| {
        let path = rime_dir.join(format!("{name}.dict.yaml"));
        stamps.push((name.to_string(), stamp_of(&path)));
        std::fs::read_to_string(&path).ok()
    });

    if traversal.missing.iter().any(|name| name == &dict_name) {
        return Err(format!(
            "方案「{schema_id}」的主码表 {dict_name}.dict.yaml 不存在或无法读取"
        ));
    }

    let entries: Vec<SchemaDictEntry> = traversal
        .entries
        .iter()
        .map(|(word, code)| SchemaDictEntry {
            word: word.clone(),
            code: code.clone(),
            commits: 0,
        })
        .collect();
    let total = entries.len() as i32;
    let read = finish_read(
        &dict_name,
        &traversal.tables,
        &traversal.missing,
        total,
        &entries,
        query,
    );

    *CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Cache {
        dict_name,
        packs,
        tables: traversal.tables,
        missing: traversal.missing,
        total,
        entries,
        stamps,
    });

    Ok(read)
}

struct Traversal {
    tables: Vec<String>,
    missing: Vec<String>,
    entries: Vec<(String, String)>,
}

/// 按 BFS 顺序读入主码表 + `import_tables`（递归）+ `packs` 的词条。
///
/// `visited` 同时负责去重与**环保护**（A 引 B、B 引 A 时会终止）。
fn traverse<F>(dict_name: &str, packs: &[String], mut read: F) -> Traversal
where
    F: FnMut(&str) -> Option<String>,
{
    let mut queue: Vec<String> = Vec::new();
    push_unique(&mut queue, dict_name);
    for pack in packs {
        push_unique(&mut queue, pack);
    }

    let mut visited: HashSet<String> = HashSet::new();
    let mut tables: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut entries: Vec<(String, String)> = Vec::new();

    let mut index = 0usize;
    while index < queue.len() {
        let name = queue[index].clone();
        index += 1;
        if !visited.insert(name.clone()) {
            continue;
        }
        match read(&name) {
            Some(text) => {
                let table = parse_code_table_text(&text);
                entries.extend(table.entries);
                tables.push(name);
                for import in table.import_tables {
                    if !visited.contains(&import) {
                        push_unique(&mut queue, &import);
                    }
                }
            }
            None => missing.push(name),
        }
    }

    Traversal {
        tables,
        missing,
        entries,
    }
}

/// 过滤 + 截断：关键词同时匹配词与码（与用户词典浏览一致）。
fn finish_read(
    dict_name: &str,
    tables: &[String],
    missing: &[String],
    total: i32,
    entries: &[SchemaDictEntry],
    query: &str,
) -> SchemaDictRead {
    let needle = query.trim().to_lowercase();
    let mut matched = 0i32;
    let mut selected: Vec<SchemaDictEntry> = Vec::new();
    for entry in entries {
        if !needle.is_empty()
            && !entry.word.to_lowercase().contains(&needle)
            && !entry.code.to_lowercase().contains(&needle)
        {
            continue;
        }
        matched += 1;
        if selected.len() < MAX_DICT_ENTRIES {
            selected.push(entry.clone());
        }
    }
    SchemaDictRead {
        dict_name: dict_name.to_string(),
        tables: tables.to_vec(),
        missing: missing.to_vec(),
        total,
        matched,
        entries: selected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "---\n\
                          name: wubi86\n\
                          import_tables:\n\
                          \x20 - wubi86_extra\n\
                          ...\n\
                          工\ta\n\
                          式\taa 100\n";

    #[test]
    fn parses_data_section_only() {
        let table = parse_code_table_text(SAMPLE);
        assert_eq!(
            table.entries,
            vec![
                ("工".to_string(), "a".to_string()),
                ("式".to_string(), "aa".to_string())
            ]
        );
        assert_eq!(table.import_tables, vec!["wubi86_extra".to_string()]);
    }

    #[test]
    fn inline_import_tables() {
        let text = "import_tables: [a, b]\n...\n";
        assert_eq!(parse_import_tables(text), vec!["a", "b"]);
    }

    #[test]
    fn dict_name_falls_back_to_schema_id() {
        assert_eq!(resolve_dict_name("translator:\n  dictionary: wubi86  # x", "s"), "wubi86");
        assert_eq!(resolve_dict_name("", "wubi86_trad"), "wubi86_trad");
    }

    #[test]
    fn packs_navigate_translator_section() {
        let text = "translator:\n  dictionary: d\n  packs: [melt_eng, custom]\n";
        assert_eq!(parse_packs(text), vec!["melt_eng", "custom"]);
    }

    /// 用真实安装目录跑一遍（`XIME_RIME_DIR=/path/to/rime cargo test ... --ignored`）。
    ///
    /// 目录内容因人而异，所以这里只断言「读得出、有词条、主表存在于 tables」。
    #[test]
    #[ignore = "需要 XIME_RIME_DIR 指向真实 rime 用户目录"]
    fn reads_real_schema_from_env_dir() {
        let Ok(dir) = std::env::var("XIME_RIME_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let schema_id = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.strip_suffix(".schema.yaml").map(str::to_string)
            })
            .find(|id| read_schema_dict(&dir, id, "").is_ok())
            .expect("目录里至少应有一个能读出词条的方案");

        let read = read_schema_dict(&dir, &schema_id, "").unwrap();
        println!(
            "方案 {schema_id}: 主表 {}，共 {} 本，{} 条词条，缺失 {:?}",
            read.dict_name,
            read.tables.len(),
            read.total,
            read.missing
        );
        assert!(read.total > 0, "方案词表应当有词条");
        assert!(read.tables.iter().any(|t| t == &read.dict_name));
    }

    #[test]
    fn reads_main_plus_imported_tables() {
        let dir = std::env::temp_dir().join(format!(
            "xime-dict-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("demo.schema.yaml"),
            "translator:\n  dictionary: demo\n",
        )
        .unwrap();
        std::fs::write(dir.join("demo.dict.yaml"), SAMPLE).unwrap();
        std::fs::write(dir.join("wubi86_extra.dict.yaml"), "...\n五\tgg\n").unwrap();

        let read = read_schema_dict(&dir, "demo", "").unwrap();
        assert_eq!(read.dict_name, "demo");
        assert_eq!(read.tables, vec!["demo", "wubi86_extra"]);
        assert_eq!(read.total, 3);
        assert!(read.missing.is_empty());

        // 关键词过滤：命中「五」
        let filtered = read_schema_dict(&dir, "demo", "五").unwrap();
        assert_eq!(filtered.matched, 1);
        assert_eq!(filtered.entries[0].word, "五");

        // 主码表缺失才报错
        std::fs::remove_file(dir.join("demo.dict.yaml")).unwrap();
        assert!(read_schema_dict(&dir, "demo", "").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
