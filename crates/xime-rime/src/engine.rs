use librime::{
    create_session, finalize, full_deploy_and_wait, get_api, initialize, is_maintenance_mode,
    join_maintenance_thread, setup, start_maintenance, DeployResult, Session, Traits,
};
use std::path::{Path, PathBuf};
use std::sync::{Once, OnceLock};

/// 进程级初始化状态（librime 的 setup/initialize 每个进程只能做一次）。
static INIT: Once = Once::new();
static INIT_ERROR: OnceLock<String> = OnceLock::new();
static USER_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static SHARED_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static DISTRIBUTION_NAME: OnceLock<String> = OnceLock::new();

/// 初始化 librime 运行时（**进程级、幂等**）。
///
/// 三个宿主的使用姿势不同，这里统一成「先 init 一次，再按需建会话」：
///
/// - Windows：一个进程一个引擎，直接 `RimeEngine::new(..)`（内部会调本函数）；
/// - macOS：IMK 每个输入上下文一个会话，先 `rime_init` 再 `new_session`；
/// - Linux：同 macOS（若将来有前端）。
///
/// 重复调用直接返回 `Ok`：`setup` / `initialize` 不能被调用两次。
pub fn rime_init(
    shared_data_dir: &Path,
    user_data_dir: &Path,
    distribution_name: &str,
) -> Result<(), RimeError> {
    rime_init_with(shared_data_dir, user_data_dir, distribution_name, None)
}

/// 同 [`rime_init`]，但可以把 librime 的日志目录指到别处。
///
/// 不指定时 librime 会把 `rime.<app>.INFO/WARNING/ERROR` 写在**用户数据目录**
/// 里——那是 rime 的数据目录，不是放日志的地方（macOS 上日志按惯例在
/// `~/Library/Logs/<产品>`，且 rime 目录会被同步/备份）。宿主传一个 macOS 惯例
/// 路径进来即可。
pub fn rime_init_with(
    shared_data_dir: &Path,
    user_data_dir: &Path,
    distribution_name: &str,
    log_dir: Option<&Path>,
) -> Result<(), RimeError> {
    let mut result = Ok(());
    INIT.call_once(|| {
        result = do_init(shared_data_dir, user_data_dir, distribution_name, log_dir);
    });
    if let Some(error) = INIT_ERROR.get() {
        return Err(RimeError::InitFailed(error.clone()));
    }
    result
}

fn do_init(
    shared_data_dir: &Path,
    user_data_dir: &Path,
    distribution_name: &str,
    log_dir: Option<&Path>,
) -> Result<(), RimeError> {
    std::fs::create_dir_all(user_data_dir)
        .map_err(|e| RimeError::InitFailed(format!("创建用户目录失败: {e}")))?;

    let mut traits = Traits::new();
    traits
        .set_shared_data_dir(shared_data_dir.to_str().unwrap_or(""))
        .set_user_data_dir(user_data_dir.to_str().unwrap_or(""))
        .set_distribution_name(distribution_name)
        .set_distribution_code_name(distribution_name)
        .set_distribution_version("1.0")
        .set_app_name("rime.xime")
        .set_min_log_level(1);
    if let Some(dir) = log_dir {
        // 目录不存在时 librime 不会自己建，日志会静默丢失。
        let _ = std::fs::create_dir_all(dir);
        traits.set_log_dir(dir.to_string_lossy().as_ref());
    }

    setup(&mut traits);
    if let Err(error) = initialize(&mut traits) {
        let message = error.to_string();
        let _ = INIT_ERROR.set(message.clone());
        return Err(RimeError::InitFailed(message));
    }

    let _ = USER_DATA_DIR.set(user_data_dir.to_path_buf());
    let _ = SHARED_DATA_DIR.set(shared_data_dir.to_path_buf());
    let _ = DISTRIBUTION_NAME.set(distribution_name.to_string());

    // 首次启动触发增量部署（构建 build/ 产物）；已经有产物时是空转。
    if start_maintenance(false).is_ok() {
        join_maintenance_thread();
    }
    Ok(())
}

/// 已初始化的用户数据目录（判断方案是否部署过时要用）。
pub fn user_data_dir() -> Option<&'static Path> {
    USER_DATA_DIR.get().map(PathBuf::as_path)
}

pub struct RimeEngine {
    session: Session,
    initialized: bool,
    shared_data_dir: PathBuf,
    user_data_dir: PathBuf,
    distribution_name: String,
    /// 用户当前选中的方案：redeploy/deploy 重建会话后必须重新选择，
    /// 否则 librime 新会话回落到 schema_list 第一个（打字时"自动换方案"）。
    selected_schema: Option<String>,
}

unsafe impl Send for RimeEngine {}
unsafe impl Sync for RimeEngine {}

impl RimeEngine {
    /// 初始化运行时并建立**默认会话**（Windows 端用法：一个进程一个引擎）。
    ///
    /// macOS 那种「每个输入上下文一个会话」的用法走 [`rime_init`] + [`Self::new_session`]。
    pub fn new(
        shared_data_dir: &Path,
        user_data_dir: &Path,
        distribution_name: &str,
    ) -> Result<Self, RimeError> {
        rime_init(shared_data_dir, user_data_dir, distribution_name)?;
        Self::new_session()
    }

    /// 在已初始化的运行时上新建一个会话。
    ///
    /// 必须先调用 [`rime_init`]（或 [`Self::new`]），否则返回
    /// [`RimeError::InitFailed`]——librime 没 initialize 时 `create_session` 会崩。
    pub fn new_session() -> Result<Self, RimeError> {
        let user_data_dir = USER_DATA_DIR.get().ok_or_else(|| {
            RimeError::InitFailed("rime 运行时尚未初始化，先调用 rime_init()".to_string())
        })?;
        let session =
            create_session().map_err(|e| RimeError::SessionCreateFailed(e.to_string()))?;
        Ok(Self {
            session,
            initialized: true,
            shared_data_dir: SHARED_DATA_DIR.get().cloned().unwrap_or_default(),
            user_data_dir: user_data_dir.clone(),
            distribution_name: DISTRIBUTION_NAME.get().cloned().unwrap_or_default(),
            selected_schema: None,
        })
    }

    pub fn process_key(&mut self, keycode: i32, modifiers: i32) -> bool {
        self.session.process_key(keycode, modifiers)
    }

    pub fn commit_composition(&mut self) -> bool {
        unsafe {
            let api = get_api();
            if api.is_null() {
                return false;
            }
            if let Some(commit) = (*api).commit_composition {
                commit(self.session.session_id()) != 0
            } else {
                false
            }
        }
    }

    pub fn clear_composition(&mut self) {
        unsafe {
            let api = get_api();
            if !api.is_null() {
                if let Some(clear) = (*api).clear_composition {
                    clear(self.session.session_id());
                }
            }
        }
    }

    pub fn get_commit(&self) -> Option<String> {
        self.session.commit().map(|c| c.text().to_string())
    }

    // ---- 以下为 macOS/IMK 侧的别名与补充 API ----
    //
    // 两个宿主历史上有各自的命名（macOS 的 `commit_text`/`preedit`/`candidates`，
    // Windows 的 `get_commit`/`get_composition`/`get_candidates`）。合并成一份实现
    // 后两套名字都保留：Windows 端零改动，macOS 端也不必改调用点。

    /// 需要上屏的已提交文本（`get_commit` 的别名）。
    pub fn commit_text(&self) -> Option<String> {
        self.get_commit()
    }

    /// 组合中的编码串（`get_input` 的别名）。
    pub fn input(&self) -> Option<String> {
        self.get_input()
    }

    /// 组合中的预显文本（IME 输入框里显示的那串）。
    pub fn preedit(&self) -> Option<String> {
        self.session
            .context()
            .and_then(|ctx| ctx.composition().preedit.map(|s: &str| s.to_string()))
    }

    /// 当前页候选（`get_candidates` 的别名）。
    pub fn candidates(&self) -> CandidateList {
        self.get_candidates()
    }

    /// 切换中英文（取反当前 ascii_mode）。
    pub fn toggle_ascii_mode(&mut self) {
        let _ = self.session.set_option("ascii_mode", !self.is_ascii_mode());
    }

    /// 当前方案 id（`get_current_schema` 的别名）。
    pub fn current_schema(&self) -> Option<String> {
        self.get_current_schema()
    }

    /// 当前方案显示名。
    pub fn schema_name(&self) -> Option<String> {
        self.session.status().ok().map(|s| s.schema_name().to_string())
    }

    /// 模拟按键序列（测试 / 调试用）。
    pub fn simulate_key_sequence(&self, sequence: &str) -> Result<(), RimeError> {
        self.session
            .simulate_key_sequence(sequence)
            .map_err(|e| RimeError::SimulateFailed(e.to_string()))
    }


    pub fn get_composition(&self) -> Option<Composition> {
        self.session.context().map(|ctx| {
            let comp = ctx.composition();
            Composition {
                length: comp.length,
                cursor_pos: comp.cursor_pos,
                sel_start: comp.sel_start,
                sel_end: comp.sel_end,
                preedit: comp.preedit.map(|s: &str| s.to_string()),
            }
        })
    }

    pub fn get_candidates(&self) -> CandidateList {
        self.session
            .context()
            .map(|ctx| {
                let menu = ctx.menu();
                let candidates = menu
                    .candidates
                    .iter()
                    .map(|c| Candidate {
                        text: c.text.to_string(),
                        comment: c.comment.map(|s: &str| s.to_string()),
                    })
                    .collect();

                CandidateList {
                    candidates,
                    highlighted: menu.highlighted_candidate_index,
                    page_no: menu.page_no,
                    is_last_page: menu.is_last_page,
                }
            })
            .unwrap_or_else(|| CandidateList {
                candidates: Vec::new(),
                highlighted: 0,
                page_no: 0,
                is_last_page: true,
            })
    }

    pub fn is_composing(&self) -> bool {
        self.session
            .status()
            .map(|s| s.is_composing)
            .unwrap_or(false)
    }

    pub fn is_ascii_mode(&self) -> bool {
        self.session
            .status()
            .map(|s| s.is_ascii_mode)
            .unwrap_or(false)
    }

    pub fn get_status(&self) -> Option<RimeEngineStatus> {
        self.session.status().ok().map(|s| RimeEngineStatus {
            is_composing: s.is_composing,
            is_ascii_mode: s.is_ascii_mode,
            schema_id: s.schema_id().to_string(),
            schema_name: s.schema_name().to_string(),
        })
    }

    pub fn select_candidate(&mut self, index: usize) -> bool {
        unsafe {
            let api = get_api();
            if api.is_null() {
                return false;
            }
            if let Some(select) = (*api).select_candidate {
                select(self.session.session_id(), index) != 0
            } else if let Some(select_on_page) = (*api).select_candidate_on_current_page {
                select_on_page(self.session.session_id(), index) != 0
            } else {
                false
            }
        }
    }

    pub fn change_page(&mut self, backward: bool) -> bool {
        unsafe {
            let api = get_api();
            if api.is_null() {
                return false;
            }
            if let Some(change) = (*api).change_page {
                change(self.session.session_id(), if backward { 1 } else { 0 }) != 0
            } else {
                false
            }
        }
    }

    pub fn get_input(&self) -> Option<String> {
        self.session.get_input().map(|s: &str| s.to_string())
    }

    pub fn set_input(&mut self, input: &str) -> bool {
        unsafe {
            let api = get_api();
            if api.is_null() {
                return false;
            }
            if let Some(set_input) = (*api).set_input {
                let c_input = std::ffi::CString::new(input).unwrap();
                set_input(self.session.session_id(), c_input.as_ptr()) != 0
            } else {
                false
            }
        }
    }

    pub fn set_option(&mut self, option: &str, value: bool) {
        let _ = self.session.set_option(option, value);
    }

    pub fn get_option(&self, option: &str) -> Option<bool> {
        self.session.get_option(option).ok()
    }

    pub fn get_schema_list(&self) -> Vec<(String, String)> {
        unsafe {
            let api = get_api();
            if api.is_null() {
                return Vec::new();
            }

            let mut list = librime_sys2::RimeSchemaList {
                size: 0,
                list: std::ptr::null_mut(),
            };

            let mut result = Vec::new();
            if let Some(get_list) = (*api).get_schema_list {
                if get_list(&mut list) != 0 {
                    for i in 0..list.size {
                        let item = list.list.add(i);
                        let id = std::ffi::CStr::from_ptr((*item).schema_id)
                            .to_string_lossy()
                            .to_string();
                        let name = std::ffi::CStr::from_ptr((*item).name)
                            .to_string_lossy()
                            .to_string();
                        result.push((id, name));
                    }
                    if let Some(free) = (*api).free_schema_list {
                        free(&mut list);
                    }
                }
            }
            result
        }
    }

    /// 方案是否已部署（build/ 里有部署产物）。只存在 `.schema.yaml` 而未部署的
    /// 方案没有编译词典，select 进会话会得到一个「所有按键不组词」的死会话
    /// （librime 加载 Schema 配置成功，但翻译器无词典可用）。
    fn schema_deployed(&self, schema_id: &str) -> bool {
        self.user_data_dir
            .join("build")
            .join(format!("{schema_id}.schema.yaml"))
            .is_file()
    }

    pub fn select_schema(&mut self, schema_id: &str) -> bool {
        if !self.schema_deployed(schema_id) {
            return false;
        }
        if self.session.select_schema(schema_id).is_ok() {
            self.selected_schema = Some(schema_id.to_string());
            true
        } else {
            false
        }
    }

    pub fn get_current_schema(&self) -> Option<String> {
        self.session
            .status()
            .ok()
            .map(|s| s.schema_id().to_string())
    }

    /// 完整重建：`finalize()` → 重新 `initialize()` → 部署 → 重建本会话。
    ///
    /// **注意：`finalize()` 会销毁整个 librime 实例，所有会话一起作废。**
    /// 单会话宿主（Windows 的 daemon）用它没问题；多会话宿主（macOS/IMK 每个输入
    /// 上下文一个会话）必须改用 [`Self::deploy`] / [`Self::full_deploy`]——那两者
    /// 只重建当前会话，不会打断别的输入框。
    pub fn redeploy(&mut self) -> bool {
        self.initialized = false;
        finalize();

        let mut traits = Traits::new();
        traits
            .set_shared_data_dir(self.shared_data_dir.to_str().unwrap_or(""))
            .set_user_data_dir(self.user_data_dir.to_str().unwrap_or(""))
            .set_distribution_name(&self.distribution_name)
            .set_distribution_code_name(&self.distribution_name)
            .set_distribution_version("1.0")
            .set_app_name("rime.xime")
            .set_min_log_level(1);

        setup(&mut traits);
        if initialize(&mut traits).is_err() {
            return false;
        }

        let result = full_deploy_and_wait();

        if is_maintenance_mode() {
            join_maintenance_thread();
        }

        if self.recreate_session() {
            self.initialized = true;
            result == DeployResult::Success
        } else {
            false
        }
    }

    pub fn deploy(&mut self) -> bool {
        if full_deploy_and_wait() != DeployResult::Success {
            return false;
        }
        // Deployment finalizes and reinitializes the Rime engine,
        // which invalidates the existing session. Create a new one.
        self.recreate_session()
    }

    /// 完整重新部署（macOS 侧沿用的名字，等价于 [`Self::deploy`]）。
    pub fn full_deploy(&mut self) -> bool {
        self.deploy()
    }

    /// 重建会话并恢复用户选中的方案（redeploy / deploy / with_user_dict_closed 共用）。
    ///
    /// 返回会话是否创建成功；方案恢复失败不算失败（只清掉记录走默认方案），
    /// 语义与原先两处内联写法完全一致。
    fn recreate_session(&mut self) -> bool {
        match create_session() {
            Ok(session) => {
                self.session = session;
                // 新会话默认回落 schema_list 第一个，必须恢复用户选中的方案。
                // 选中的方案若已不在部署产物里（被移出方案列表后重新部署），
                // 放弃恢复并清掉记录——重选一个未部署方案会固化死会话。
                if let Some(id) = self.selected_schema.clone() {
                    if self.schema_deployed(&id) {
                        let _ = self.session.select_schema(&id);
                    } else {
                        self.selected_schema = None;
                    }
                }
                true
            }
            Err(_) => false,
        }
    }

    /// 在「用户词典已关闭」的状态下执行一次操作。
    ///
    /// librime 的 `user_dict_manager.h` 有明确要求：Backup/Restore/Export/Import
    /// 之前用户词典必须处于关闭状态。本引擎只有当前这一个会话持有它，
    /// 所以「关闭」= 先销毁会话，操作完再重建（对齐安卓版 `withUserDictClosed`）。
    ///
    /// 代价：正在输入的句子（composition）会丢掉、`ascii_mode` 等会话级开关回落
    /// 默认——调用方要在界面上说明「写入会打断正在进行的输入」。方案选择照常恢复。
    /// 无论 op 成败都会重建会话；重建失败再退到完整的 [`Self::redeploy`] 自救，
    /// 仍失败才报错（此时引擎不可用，重启输入法服务才能恢复）。
    pub fn with_user_dict_closed<F, T>(&mut self, op: F) -> Result<T, String>
    where
        F: FnOnce() -> Result<T, String>,
    {
        // 先关掉当前会话（持有 user dict 的唯一入口）。失败也继续——
        // 下一步反正要重建，重建成功与否才是真正的成败。
        let _ = self.session.close();
        let result = op();
        if self.recreate_session() {
            return result;
        }
        if self.redeploy() {
            return result;
        }
        Err("重建 rime 会话失败，输入法服务需要重启".to_string())
    }

    pub fn get_version(&self) -> Option<String> {
        unsafe {
            let api = get_api();
            if api.is_null() {
                return None;
            }
            if let Some(get_ver) = (*api).get_version {
                let ptr = get_ver();
                if ptr.is_null() {
                    None
                } else {
                    std::ffi::CStr::from_ptr(ptr)
                        .to_str()
                        .ok()
                        .map(|s: &str| s.to_string())
                }
            } else {
                None
            }
        }
    }
}

impl Drop for RimeEngine {
    fn drop(&mut self) {
        // **不能在这里 finalize()。**
        //
        // `finalize()` 销毁的是整个 librime 实例，不是某个会话：多会话宿主
        // （macOS/IMK 每个输入上下文一个 RimeEngine）里，关掉一个输入框就会把
        // 别人正在用的运行时一起拆掉，之后 `create_session()` 直接失败
        // （实测：e2e 里第一个测试结束、第二个测试建会话报 SessionCreateFailed）。
        //
        // 会话本身的回收由 `Session` 的 Drop 负责；进程退出时 librime 由静态
        // 析构收尾，不需要我们显式 finalize。
    }
}

#[derive(Debug, Clone)]
pub struct RimeEngineStatus {
    pub is_composing: bool,
    pub is_ascii_mode: bool,
    pub schema_id: String,
    pub schema_name: String,
}

#[derive(Debug, Clone)]
pub struct Composition {
    pub length: usize,
    pub cursor_pos: usize,
    pub sel_start: usize,
    pub sel_end: usize,
    pub preedit: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub text: String,
    pub comment: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CandidateList {
    pub candidates: Vec<Candidate>,
    pub highlighted: usize,
    pub page_no: usize,
    pub is_last_page: bool,
}

impl Default for CandidateList {
    fn default() -> Self {
        Self {
            candidates: Vec::new(),
            highlighted: 0,
            page_no: 0,
            // 没有候选时按「已是最后一页」处理：UI 据此隐藏翻页箭头。
            is_last_page: true,
        }
    }
}

#[derive(Debug)]
pub enum RimeError {
    ApiNotFound,
    InitFailed(String),
    SessionCreateFailed(String),
    StatusError(String),
    LockFailed,
    SimulateFailed(String),
}

impl std::fmt::Display for RimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RimeError::ApiNotFound => write!(f, "Rime API not found (rime.dll missing)"),
            RimeError::InitFailed(msg) => write!(f, "Rime initialization failed: {}", msg),
            RimeError::SessionCreateFailed(msg) => {
                write!(f, "Failed to create Rime session: {}", msg)
            }
            RimeError::StatusError(msg) => write!(f, "Failed to get status: {}", msg),
            RimeError::LockFailed => write!(f, "Failed to acquire initialization lock"),
            RimeError::SimulateFailed(msg) => write!(f, "Simulate key sequence failed: {}", msg),
        }
    }
}

impl std::error::Error for RimeError {}
