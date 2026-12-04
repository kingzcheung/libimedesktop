//! 只读访问 librime 的**已部署**配置。
//!
//! 事实依据（librime `src/rime/core_module.cc`）：`config` / `schema` 两个组件
//! 注册时用的是 `DeployedConfigResourceProvider`，根目录是 `<user>/build`、
//! 兜底是 prebuilt 目录。也就是说 `RimeSchemaOpen` / `RimeConfigOpen` 读的是
//! **部署产物**，不是源 `<id>.schema.yaml`：
//!
//! - 部署前打开会「成功」但配置为空——`ConfigLoader::LoadConfig` 忽略
//!   `LoadFromFile` 的返回值（`config_component.cc`），所以**空 ≠ 没开关，
//!   空 = 没部署**，调用方必须自己判断；
//! - 部署后拿到的是 `__include` / `__patch` / `<id>.custom.yaml` 全部合并好的
//!   生效视图，不需要调用方自己实现优先级链。
//!
//! 因此典型用法是「部署 → 打开 → 读 → 关闭 →（改配置）→ 再部署 → 再读」。

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};

use crate::error::{Error, Result};
use crate::get_api;

/// 一个已打开的 librime 配置句柄。关闭由 `Drop` 负责。
pub struct Config {
    inner: librime_sys2::RimeConfig,
}

impl Config {
    /// 打开某个方案的**已部署**配置（`RimeSchemaOpen`）。
    ///
    /// 方案尚未部署时本函数仍返回 `Ok`，但读取全是空值——用
    /// [`Config::is_empty`] 区分「没部署」和「方案本来就没有这个键」。
    pub fn open_schema(schema_id: &str) -> Result<Self> {
        let api = get_api();
        if api.is_null() {
            return Err(Error::ApiNotInitialized);
        }
        let open =
            unsafe { (*api).schema_open }.ok_or(Error::FunctionNotAvailable("schema_open"))?;
        Self::open_with(open, schema_id)
    }

    /// 打开任意已部署配置（`RimeConfigOpen`），例如 `default`。
    pub fn open_deployed(config_id: &str) -> Result<Self> {
        let api = get_api();
        if api.is_null() {
            return Err(Error::ApiNotInitialized);
        }
        let open =
            unsafe { (*api).config_open }.ok_or(Error::FunctionNotAvailable("config_open"))?;
        Self::open_with(open, config_id)
    }

    fn open_with(
        open: unsafe extern "C" fn(*const c_char, *mut librime_sys2::RimeConfig) -> c_int,
        id: &str,
    ) -> Result<Self> {
        let id_c = CString::new(id)?;
        let mut inner = librime_sys2::RimeConfig {
            ptr: std::ptr::null_mut(),
        };
        if unsafe { open(id_c.as_ptr(), &mut inner) } == 0 || inner.ptr.is_null() {
            return Err(Error::FunctionNotAvailable("config open returned false"));
        }
        Ok(Self { inner })
    }

    /// 配置是否为空（= 方案未部署，或文件不存在）。
    pub fn is_empty(&self) -> bool {
        self.list_len("") == 0
    }

    /// 读字符串。目标不是标量或键不存在时返回 `None`。
    pub fn get_string(&self, key: &str) -> Option<String> {
        let api = get_api();
        if api.is_null() {
            return None;
        }
        let f = unsafe { (*api).config_get_cstring }?;
        let key_c = CString::new(key).ok()?;
        let mut cfg = self.handle();
        let ptr = unsafe { f(&mut cfg, key_c.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        Some(
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned(),
        )
    }

    /// 读整数。
    pub fn get_int(&self, key: &str) -> Option<i32> {
        let api = get_api();
        if api.is_null() {
            return None;
        }
        let f = unsafe { (*api).config_get_int }?;
        let key_c = CString::new(key).ok()?;
        let mut cfg = self.handle();
        let mut value: c_int = 0;
        if unsafe { f(&mut cfg, key_c.as_ptr(), &mut value) } == 0 {
            return None;
        }
        Some(value)
    }

    /// 读布尔值。键不存在或不是布尔时返回 `None`。
    ///
    /// 注意 YAML 里的 `true/false` 在 libyaml 里是**布尔**节点，用 `get_string`
    /// 读会失败（`config_get_cstring` 只接受标量字符串），所以 `switch_key` 这类
    /// 混合类型配置必须按类型分别读。
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        let api = get_api();
        if api.is_null() {
            return None;
        }
        let f = unsafe { (*api).config_get_bool }?;
        let key_c = CString::new(key).ok()?;
        let mut cfg = self.handle();
        let mut value: librime_sys2::Bool = 0;
        if unsafe { f(&mut cfg, key_c.as_ptr(), &mut value) } == 0 {
            return None;
        }
        Some(value != 0)
    }

    /// 读浮点数（YAML 的 `1.2`）。
    pub fn get_double(&self, key: &str) -> Option<f64> {
        let api = get_api();
        if api.is_null() {
            return None;
        }
        let f = unsafe { (*api).config_get_double }?;
        let key_c = CString::new(key).ok()?;
        let mut cfg = self.handle();
        let mut value: f64 = 0.0;
        if unsafe { f(&mut cfg, key_c.as_ptr(), &mut value) } == 0 {
            return None;
        }
        Some(value)
    }

    /// 列表长度。键不存在或不是列表时返回 0。
    pub fn list_len(&self, key: &str) -> usize {
        let api = get_api();
        if api.is_null() {
            return 0;
        }
        let Some(f) = (unsafe { (*api).config_list_size }) else {
            return 0;
        };
        let Ok(key_c) = CString::new(key) else {
            return 0;
        };
        let mut cfg = self.handle();
        unsafe { f(&mut cfg, key_c.as_ptr()) }
    }

    /// 拷贝一份 `RimeConfig` 值给 C 侧传指针用（不转移所有权）。
    fn handle(&self) -> librime_sys2::RimeConfig {
        librime_sys2::RimeConfig {
            ptr: self.inner.ptr,
        }
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        let api = get_api();
        if api.is_null() || self.inner.ptr.is_null() {
            return;
        }
        if let Some(close) = unsafe { (*api).config_close } {
            unsafe { close(&mut self.inner) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 未初始化 / 方案不存在时不能 panic，只能返回错误或空配置。
    #[test]
    fn missing_schema_never_panics() {
        if let Ok(config) = Config::open_schema("__definitely_missing__") {
            assert_eq!(config.list_len("switches"), 0);
            assert!(config.get_string("schema/name").is_none());
        }
    }
}
