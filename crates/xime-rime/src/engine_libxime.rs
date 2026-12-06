#![allow(unused_unsafe)]
//! 纯 Rust 后端：用 `libxime`（../libxime）顶替 C++ librime。
//!
//! 由 `--features libxime` 选中，与 `engine.rs`（librime 后端）**互斥**：两边
//! 对外暴露同一套类型与函数，宿主的调用点一行不用改。
//!
//! ## 为什么走 dlopen 而不是 cargo 依赖
//!
//! libxime 是相邻仓库（`../libxime`），如果写成 `path` 依赖，任何没克隆它的
//! 人连 `cargo build`（默认后端）都过不了——Cargo 在解析工作区时就会读到那条
//! 路径。改用它的 **C ABI**（`include/xime_api.h`，crate `api` 产出 cdylib）
//! 在运行时 `dlopen`，编译期零依赖：没有这个 feature 的构建完全不受影响，
//! 打开 feature 也只要求运行机器上有那份 dylib。
//!
//! dylib 查找顺序：
//!
//! 1. 环境变量 `XIME_LIBXIME_LIB`（显式指定，便于测试）；
//! 2. 可执行文件同目录的 `libximeapi.dylib` / `libapi.dylib`；
//! 3. `~/vscode/libxime/target/{release,debug}/libapi.dylib`（本机开发路径）；
//! 4. 系统库路径（`/usr/local/lib`、`/opt/homebrew/lib`）。
//!
//! ## 与 librime 后端的差异（libxime 的既有能力边界）
//!
//! - 没有进程级 Traits / finalize：`rime_init` 调 `xime_initialize` 指目录；
//! - 会话是不透明指针 `*mut XimeSession`；
//! - 选项是进程级（`xime_set_option` / `xime_get_option`）；
//! - 没有「第几页 / 是否最后一页」的查询，`is_last_page` 只能按「当前页候选数
//!   小于每页开头给出的数量」近似；
//! - libxime 的 `process_key` 目前没接「空格/数字选词」（实测有候选时按空格
//!   输入串不变也未上屏），这里在按键无效果时用 `xime_select_candidate` 兜底。

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

// macOS 的 dlopen/dlsym 在 libSystem 里，总是已链接；Linux 需要 -ldl。
#[cfg_attr(target_os = "linux", link(name = "dl"))]
extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *mut c_char;
}

const RTLD_NOW: c_int = 2;

/// 已加载的 libxime。
struct Dylib {
    handle: *mut c_void,
    path: String,
}

// dlopen 得到的句柄可跨线程使用（libxime 自己保证内部同步）。
unsafe impl Send for Dylib {}
unsafe impl Sync for Dylib {}

static LIB: OnceLock<Option<Dylib>> = OnceLock::new();
static INIT_ERROR: OnceLock<String> = OnceLock::new();
static USER_DATA_DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
static DEFAULT_SCHEMA: OnceLock<String> = OnceLock::new();
/// 每个 `RimeEngine` 一个会话指针；这里只用来在 Drop 时销毁。
static SESSIONS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn library() -> Option<&'static Dylib> {
    LIB.get_or_init(load_library).as_ref()
}

fn load_library() -> Option<Dylib> {
    let candidates: Vec<String> = if let Ok(path) = std::env::var("XIME_LIBXIME_LIB") {
        vec![path]
    } else {
        let mut list = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for name in ["libximeapi.dylib", "libapi.dylib"] {
                    list.push(dir.join(name).display().to_string());
                }
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            for profile in ["release", "debug"] {
                list.push(
                    Path::new(&home)
                        .join(format!("vscode/libxime/target/{profile}/libapi.dylib"))
                        .display()
                        .to_string(),
                );
            }
        }
        for dir in ["/usr/local/lib", "/opt/homebrew/lib"] {
            list.push(format!("{dir}/libapi.dylib"));
        }
        list
    };

    for path in candidates {
        let Ok(c_path) = CString::new(path.clone()) else {
            continue;
        };
        // SAFETY: path 是合法 C 字符串，句柄只在此处取得、之后全程保留。
        let handle = unsafe { dlopen(c_path.as_ptr(), RTLD_NOW) };
        if !handle.is_null() {
            tracing::info!("libxime 已加载：{path}");
            return Some(Dylib { handle, path });
        }
    }
    let message = format!(
        "找不到 libxime 动态库（设置 XIME_LIBXIME_LIB 指向 libapi.dylib）。dlerror: {}",
        dlerror_text()
    );
    tracing::error!("{message}");
    let _ = INIT_ERROR.set(message);
    None
}

fn dlerror_text() -> String {
    // SAFETY: dlerror 返回线程内的 C 字符串或 NULL。
    unsafe {
        let error = dlerror();
        if error.is_null() {
            String::new()
        } else {
            CStr::from_ptr(error).to_string_lossy().into_owned()
        }
    }
}

/// 取一个导出符号，转成对应的函数指针。
fn symbol<F: Copy>(name: &str) -> Option<F> {
    let lib = library()?;
    let Ok(c_name) = CString::new(name) else {
        return None;
    };
    // SAFETY: 符号名以 NUL 结尾；调用方保证 F 与头文件里的签名一致。
    let ptr = unsafe { dlsym(lib.handle, c_name.as_ptr()) };
    if ptr.is_null() {
        tracing::warn!("libxime 缺少符号：{name}");
        return None;
    }
    Some(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&ptr) })
}

fn c_string(text: String) -> Option<CString> {
    CString::new(text).ok()
}

/// 把库返回的 `char*` 取成 String 并交还给库释放。
fn take_string(ptr: *mut c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: 指针由库分配、以 NUL 结尾；释放函数与分配函数成对。
    unsafe {
        let text = CStr::from_ptr(ptr).to_string_lossy().into_owned();
        if let Some(free) = symbol::<extern "C" fn(*mut c_char)>("xime_free_string") {
            free(ptr);
        }
        Some(text)
    }
}

/// 初始化（进程级、幂等）。
pub fn rime_init(
    shared_data_dir: &Path,
    user_data_dir: &Path,
    distribution_name: &str,
) -> Result<(), RimeError> {
    rime_init_with(shared_data_dir, user_data_dir, distribution_name, None)
}

/// 同 [`rime_init`]；libxime 自己不管日志，`log_dir` 忽略。
pub fn rime_init_with(
    shared_data_dir: &Path,
    user_data_dir: &Path,
    distribution_name: &str,
    log_dir: Option<&Path>,
) -> Result<(), RimeError> {
    let _ = distribution_name;
    let _ = log_dir;

    let Some(lib) = library() else {
        let message = INIT_ERROR
            .get()
            .cloned()
            .unwrap_or_else(|| "libxime 未加载".to_string());
        return Err(RimeError::ApiNotFound.with_detail(message));
    };
    let _ = &lib.path;

    std::fs::create_dir_all(user_data_dir)
        .map_err(|e| RimeError::InitFailed(format!("创建用户目录失败: {e}")))?;

    let Some(initialize) =
        symbol::<extern "C" fn(*const c_char, *const c_char) -> bool>("xime_initialize")
    else {
        return Err(RimeError::ApiNotFound);
    };
    let user = c_string(user_data_dir.display().to_string())
        .ok_or_else(|| RimeError::InitFailed("用户目录含 NUL".to_string()))?;
    let shared = c_string(shared_data_dir.display().to_string())
        .ok_or_else(|| RimeError::InitFailed("共享目录含 NUL".to_string()))?;
    // SAFETY: 两个指针都在本次调用期间有效。
    if !unsafe { initialize(user.as_ptr(), shared.as_ptr()) } {
        return Err(RimeError::InitFailed("xime_initialize 返回 false".to_string()));
    }

    // libxime 只在它自己的 data_dir 里找 `<id>.schema.yaml`（`xime_initialize`
    // 直接忽略 shared 目录），而 rime 的惯例是「共享目录只读 + 用户目录可写」。
    // 用户目录还没有方案时，先把随包数据复制进来，否则既部署不出码表、也切不了方案。
    if !has_schema(user_data_dir) && has_schema(shared_data_dir) {
        copy_tree(shared_data_dir, user_data_dir)
            .map_err(|e| RimeError::InitFailed(format!("复制随包方案数据失败: {e}")))?;
    }

    if let Some(deploy) = symbol::<extern "C" fn() -> bool>("xime_deploy") {
        // SAFETY: 无参数。
        if !unsafe { deploy() } {
            tracing::warn!("xime_deploy 返回 false（继续尝试读取既有产物）");
        }
    }

    let _ = USER_DATA_DIR.set(user_data_dir.to_path_buf());
    let _ = DEFAULT_SCHEMA.set(default_schema_id(user_data_dir));
    Ok(())
}

/// 已初始化的用户数据目录。
pub fn user_data_dir() -> Option<&'static Path> {
    USER_DATA_DIR.get().map(std::path::PathBuf::as_path)
}

fn has_schema(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".schema.yaml")
            })
        })
        .unwrap_or(false)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)?.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        // 用户定制与部署产物不复制（与 ensure_bundled_rime_data 一致）。
        if name_str.ends_with(".custom.yaml") || name_str == "build" || name_str.starts_with('.') {
            continue;
        }
        let src = entry.path();
        let dest = to.join(&name);
        if src.is_dir() {
            std::fs::create_dir_all(&dest)?;
            copy_tree(&src, &dest)?;
        } else if src.is_file() {
            std::fs::copy(&src, &dest)?;
        }
    }
    Ok(())
}

/// 默认方案：`default.custom.yaml` 的 `schema_list` 第一项，否则目录里第一个方案。
fn default_schema_id(user: &Path) -> String {
    if let Ok(text) = std::fs::read_to_string(user.join("default.custom.yaml")) {
        if let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(&text) {
            if let Some(id) = doc
                .get("patch")
                .and_then(|patch| patch.get("schema_list"))
                .and_then(|list| list.as_sequence())
                .and_then(|list| list.first())
                .and_then(|item| item.get("schema"))
                .and_then(|schema| schema.as_str())
            {
                return id.to_string();
            }
        }
    }
    let mut ids: Vec<String> = std::fs::read_dir(user)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    name.strip_suffix(".schema.yaml").map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids.into_iter().next().unwrap_or_default()
}

/// 一个输入会话。
pub struct RimeEngine {
    session: *mut c_void,
}

// 会话指针只在持有它的地方用；`RimeEngine` 按值持有、`&mut self` 方法串行访问。
unsafe impl Send for RimeEngine {}

impl RimeEngine {
    /// 初始化运行时并建立默认会话。
    pub fn new(
        shared_data_dir: &Path,
        user_data_dir: &Path,
        distribution_name: &str,
    ) -> Result<Self, RimeError> {
        rime_init(shared_data_dir, user_data_dir, distribution_name)?;
        Self::new_session()
    }

    /// 新建会话并切到默认方案。
    pub fn new_session() -> Result<Self, RimeError> {
        if USER_DATA_DIR.get().is_none() {
            return Err(RimeError::InitFailed(
                "libxime 运行时尚未初始化，先调用 rime_init()".to_string(),
            ));
        }
        let create = symbol::<extern "C" fn() -> *mut c_void>("xime_create_session")
            .ok_or(RimeError::ApiNotFound)?;
        // SAFETY: 无参数，返回值由库拥有。
        let session = unsafe { create() };
        if session.is_null() {
            return Err(RimeError::SessionCreateFailed(
                "xime_create_session 返回空".to_string(),
            ));
        }
        SESSIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(session as usize);

        let engine = Self { session };
        let schema = DEFAULT_SCHEMA.get().cloned().unwrap_or_default();
        if !schema.is_empty() {
            let _ = engine.switch_schema(&schema);
        }
        Ok(engine)
    }

    fn switch_schema(&self, schema_id: &str) -> bool {
        let Some(switch) = symbol::<extern "C" fn(*mut c_void, *const c_char) -> bool>(
            "xime_switch_schema",
        ) else {
            return false;
        };
        let Some(id) = c_string(schema_id.to_string()) else {
            return false;
        };
        // SAFETY: 会话指针有效，id 在调用期间有效。
        unsafe { switch(self.session, id.as_ptr()) }
    }

    fn context(&self) -> Option<(String, Vec<String>, Vec<String>, bool)> {
        let input_fn =
            symbol::<extern "C" fn(*mut c_void) -> *mut c_char>("xime_get_input")?;
        let count_fn =
            symbol::<extern "C" fn(*mut c_void) -> usize>("xime_get_page_candidate_count")?;
        let candidate_fn =
            symbol::<extern "C" fn(*mut c_void, usize) -> *mut c_char>("xime_get_page_candidate")?;
        let comment_fn =
            symbol::<extern "C" fn(*mut c_void, usize) -> *mut c_char>("xime_get_candidate_comment")?;
        let menu_fn = symbol::<extern "C" fn(*mut c_void) -> bool>("xime_get_has_menu")?;

        // SAFETY: 所有指针都由库返回、经 take_string 释放。
        unsafe {
            let input = take_string(input_fn(self.session)).unwrap_or_default();
            let has_menu = menu_fn(self.session);
            let count = count_fn(self.session);
            let mut candidates = Vec::with_capacity(count);
            let mut comments = Vec::with_capacity(count);
            for index in 0..count {
                candidates.push(take_string(candidate_fn(self.session, index)).unwrap_or_default());
                comments.push(take_string(comment_fn(self.session, index)).unwrap_or_default());
            }
            Some((input, candidates, comments, has_menu))
        }
    }

    /// 处理一个按键（见模块文档里关于选词键兜底的说明）。
    pub fn process_key(&mut self, keycode: i32, modifiers: i32) -> bool {
        let Some(process) = symbol::<extern "C" fn(*mut c_void, u32, c_int) -> bool>(
            "xime_process_key",
        ) else {
            return false;
        };
        let before = self.context();
        // SAFETY: 会话指针有效。
        let handled = unsafe { process(self.session, keycode as u32, modifiers) };
        if !handled {
            return false;
        }
        let after = self.context();
        if let (Some((before_input, _, _, _)), Some((after_input, _, _, has_menu))) = (before, after)
        {
            if before_input == after_input && has_menu {
                if let Some(index) = selection_index(keycode, modifiers) {
                    if self.select_candidate(index) {
                        return true;
                    }
                }
            }
        }
        handled
    }

    pub fn commit_composition(&mut self) -> bool {
        let Some(commit) =
            symbol::<extern "C" fn(*mut c_void) -> *mut c_char>("xime_commit")
        else {
            return false;
        };
        // SAFETY: 会话指针有效，返回的字符串由 take_string 释放。
        unsafe { take_string(commit(self.session)).is_some_and(|text| !text.is_empty()) }
    }

    pub fn clear_composition(&mut self) {
        let _ = self.set_input("");
    }

    pub fn get_commit(&self) -> Option<String> {
        let committed =
            symbol::<extern "C" fn(*mut c_void) -> *mut c_char>("xime_get_committed_text")?;
        // SAFETY: 会话指针有效。
        unsafe { take_string(committed(self.session)).filter(|text| !text.is_empty()) }
    }

    pub fn commit_text(&self) -> Option<String> {
        self.get_commit()
    }

    pub fn get_composition(&self) -> Option<Composition> {
        let input = self.get_input()?;
        Some(Composition {
            length: input.len(),
            cursor_pos: input.len(),
            sel_start: 0,
            sel_end: 0,
            preedit: Some(input),
        })
    }

    pub fn get_candidates(&self) -> CandidateList {
        let Some((_, candidates, comments, has_menu)) = self.context() else {
            return CandidateList::default();
        };
        CandidateList {
            highlighted: 0,
            page_no: 0,
            // libxime 不提供「是否最后一页」；没有候选时才当作最后一页。
            is_last_page: !has_menu,
            candidates: candidates
                .into_iter()
                .zip(comments)
                .map(|(text, comment)| Candidate {
                    text,
                    comment: (!comment.is_empty()).then_some(comment),
                })
                .collect(),
        }
    }

    pub fn candidates(&self) -> CandidateList {
        self.get_candidates()
    }

    pub fn is_composing(&self) -> bool {
        self.get_input().is_some()
    }

    pub fn is_ascii_mode(&self) -> bool {
        self.get_option("ascii_mode").unwrap_or(false)
    }

    pub fn get_status(&self) -> Option<RimeEngineStatus> {
        Some(RimeEngineStatus {
            is_composing: self.is_composing(),
            is_ascii_mode: self.is_ascii_mode(),
            schema_id: self.get_current_schema().unwrap_or_default(),
            schema_name: self.schema_name().unwrap_or_default(),
        })
    }

    pub fn select_candidate(&mut self, index: usize) -> bool {
        let Some(select) =
            symbol::<extern "C" fn(*mut c_void, usize) -> bool>("xime_select_candidate")
        else {
            return false;
        };
        // SAFETY: 会话指针有效。
        unsafe { select(self.session, index) }
    }

    pub fn change_page(&mut self, backward: bool) -> bool {
        let name = if backward {
            "xime_page_up"
        } else {
            "xime_page_down"
        };
        let Some(page) = symbol::<extern "C" fn(*mut c_void) -> bool>(name) else {
            return false;
        };
        // SAFETY: 会话指针有效。
        unsafe { page(self.session) }
    }

    pub fn get_input(&self) -> Option<String> {
        let input = symbol::<extern "C" fn(*mut c_void) -> *mut c_char>("xime_get_input")?;
        // SAFETY: 会话指针有效。
        unsafe { take_string(input(self.session)).filter(|text| !text.is_empty()) }
    }

    pub fn input(&self) -> Option<String> {
        self.get_input()
    }

    pub fn preedit(&self) -> Option<String> {
        self.get_input()
    }

    pub fn set_input(&mut self, input: &str) -> bool {
        let Some(set) =
            symbol::<extern "C" fn(*mut c_void, *const c_char) -> bool>("xime_set_input")
        else {
            return false;
        };
        let Some(text) = c_string(input.to_string()) else {
            return false;
        };
        // SAFETY: 会话指针有效，text 在调用期间有效。
        unsafe { set(self.session, text.as_ptr()) }
    }

    pub fn set_option(&mut self, option: &str, value: bool) {
        let Some(set) = symbol::<extern "C" fn(*const c_char, bool)>("xime_set_option") else {
            return;
        };
        let Some(name) = c_string(option.to_string()) else {
            return;
        };
        // SAFETY: name 在调用期间有效。
        unsafe { set(name.as_ptr(), value) }
    }

    pub fn get_option(&self, option: &str) -> Option<bool> {
        let get = symbol::<extern "C" fn(*const c_char) -> bool>("xime_get_option")?;
        let name = c_string(option.to_string())?;
        // SAFETY: name 在调用期间有效。
        Some(unsafe { get(name.as_ptr()) })
    }

    pub fn get_schema_list(&self) -> Vec<(String, String)> {
        schema_list_from_dir(USER_DATA_DIR.get().map(std::path::PathBuf::as_path))
    }

    pub fn select_schema(&mut self, schema_id: &str) -> bool {
        self.switch_schema(schema_id)
    }

    pub fn get_current_schema(&self) -> Option<String> {
        let get = symbol::<extern "C" fn(*mut c_void) -> *mut c_char>("xime_get_schema_id")?;
        // SAFETY: 会话指针有效。
        unsafe { take_string(get(self.session)).filter(|id| !id.is_empty()) }
    }

    pub fn current_schema(&self) -> Option<String> {
        self.get_current_schema()
    }

    pub fn schema_name(&self) -> Option<String> {
        let get = symbol::<extern "C" fn(*mut c_void) -> *mut c_char>("xime_get_schema_name")?;
        // SAFETY: 会话指针有效。
        unsafe { take_string(get(self.session)).filter(|name| !name.is_empty()) }
    }

    pub fn deploy(&mut self) -> bool {
        symbol::<extern "C" fn() -> bool>("xime_deploy")
            .map(|deploy| {
                // SAFETY: 无参数。
                unsafe { deploy() }
            })
            .unwrap_or(false)
    }

    pub fn full_deploy(&mut self) -> bool {
        self.deploy()
    }

    pub fn redeploy(&mut self) -> bool {
        self.deploy()
    }

    pub fn simulate_key_sequence(&self, sequence: &str) -> Result<(), RimeError> {
        let process = symbol::<extern "C" fn(*mut c_void, u32, c_int) -> bool>("xime_process_key")
            .ok_or(RimeError::ApiNotFound)?;
        for ch in sequence.chars() {
            // SAFETY: 会话指针有效。
            let handled = unsafe { process(self.session, ch as u32, 0) };
            if !handled {
                return Err(RimeError::SimulateFailed(format!("按键 {ch} 未被消费")));
            }
        }
        Ok(())
    }

    pub fn get_version(&self) -> Option<String> {
        let version = symbol::<extern "C" fn() -> *const c_char>("xime_get_version")?;
        // SAFETY: 返回静态字符串，不需要释放。
        Some(unsafe { CStr::from_ptr(version()).to_string_lossy().into_owned() })
    }

    /// libxime 的用户词典是会话内对象，没有「打开/关闭文件」的语义，直接执行。
    pub fn with_user_dict_closed<F, T>(&mut self, op: F) -> Result<T, String>
    where
        F: FnOnce() -> Result<T, String>,
    {
        op()
    }
}

impl Drop for RimeEngine {
    fn drop(&mut self) {
        let Some(destroy) =
            symbol::<extern "C" fn(*mut c_void) -> bool>("xime_destroy_session")
        else {
            return;
        };
        // SAFETY: 会话指针由 create_session 取得且未重复销毁。
        unsafe {
            destroy(self.session);
        }
        SESSIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|session| *session != self.session as usize);
    }
}

/// 空格 / 数字键 → 候选下标（与 librime 的默认选词键一致）。
fn selection_index(keycode: i32, modifiers: i32) -> Option<usize> {
    const CTRL_ALT_SUPER: i32 = (1 << 1) | (1 << 2) | (1 << 3);
    if modifiers & CTRL_ALT_SUPER != 0 {
        return None;
    }
    match keycode {
        0x20 => Some(0),
        code @ 0x31..=0x39 => Some((code - 0x31) as usize),
        0x30 => Some(9),
        _ => None,
    }
}

fn schema_list_from_dir(dir: Option<&Path>) -> Vec<(String, String)> {
    let Some(dir) = dir else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut list: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".schema.yaml")?.to_string();
            let display = std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| serde_yaml::from_str::<serde_yaml::Value>(&text).ok())
                .and_then(|doc| {
                    doc.get("schema")
                        .and_then(|schema| schema.get("name"))
                        .and_then(|name| name.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| id.clone());
            Some((id, display))
        })
        .collect();
    list.sort();
    list
}

/// 引擎错误（与 librime 后端的变体保持一致，宿主不用改 match）。
#[derive(Debug)]
pub enum RimeError {
    ApiNotFound,
    InitFailed(String),
    SessionCreateFailed(String),
    StatusError(String),
    LockFailed,
    SimulateFailed(String),
}

impl RimeError {
    fn with_detail(self, detail: String) -> Self {
        match self {
            RimeError::ApiNotFound => RimeError::InitFailed(detail),
            other => other,
        }
    }
}

impl std::fmt::Display for RimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RimeError::ApiNotFound => write!(f, "Xime API not found"),
            RimeError::InitFailed(msg) => write!(f, "Rime initialization failed: {msg}"),
            RimeError::SessionCreateFailed(msg) => write!(f, "Failed to create session: {msg}"),
            RimeError::StatusError(msg) => write!(f, "Failed to get status: {msg}"),
            RimeError::LockFailed => write!(f, "Failed to acquire initialization lock"),
            RimeError::SimulateFailed(msg) => write!(f, "Simulate key sequence failed: {msg}"),
        }
    }
}

impl std::error::Error for RimeError {}

/// 一组候选。
#[derive(Debug, Clone, Default)]
pub struct CandidateList {
    pub candidates: Vec<Candidate>,
    pub highlighted: usize,
    pub page_no: usize,
    pub is_last_page: bool,
}

/// 一条候选。
#[derive(Debug, Clone)]
pub struct Candidate {
    pub text: String,
    pub comment: Option<String>,
}

/// 组合串状态。
#[derive(Debug, Clone)]
pub struct Composition {
    pub length: usize,
    pub cursor_pos: usize,
    pub sel_start: usize,
    pub sel_end: usize,
    pub preedit: Option<String>,
}

/// 引擎状态。
#[derive(Debug, Clone)]
pub struct RimeEngineStatus {
    pub is_composing: bool,
    pub is_ascii_mode: bool,
    pub schema_id: String,
    pub schema_name: String,
}
