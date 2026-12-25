use std::fmt;
use std::io;

/// 统一错误类型；所有模块均可返回，UI 层直接显示 `to_string()`。
#[derive(Debug)]
pub enum CoreError {
    Io(io::Error),
    Json(serde_json::Error),
    Http(String),
    Path(String),
    HashMismatch { expected: String, actual: String },
    SizeMismatch { expected: u64, actual: u64 },
    LimitExceeded(String),
    Zip(String),
    Cancelled,
    Unsupported(String),
    Auth(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoreError::Io(e) => write!(f, "文件操作失败: {e}"),
            CoreError::Json(e) => write!(f, "JSON 解析失败: {e}"),
            CoreError::Http(e) => write!(f, "网络请求失败: {e}"),
            CoreError::Path(e) => write!(f, "路径不安全: {e}"),
            CoreError::HashMismatch { expected, actual } => {
                write!(f, "文件校验失败：期望 {expected}，实际 {actual}")
            }
            CoreError::SizeMismatch { expected, actual } => {
                write!(f, "文件大小不符：期望 {expected}，实际 {actual}")
            }
            CoreError::LimitExceeded(e) => write!(f, "超出安全限制: {e}"),
            CoreError::Zip(e) => write!(f, "压缩包处理失败: {e}"),
            CoreError::Cancelled => write!(f, "任务已取消"),
            CoreError::Unsupported(e) => write!(f, "暂不支持: {e}"),
            CoreError::Auth(e) => write!(f, "登录失败: {e}"),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<io::Error> for CoreError {
    fn from(v: io::Error) -> Self {
        CoreError::Io(v)
    }
}
impl From<serde_json::Error> for CoreError {
    fn from(v: serde_json::Error) -> Self {
        CoreError::Json(v)
    }
}

pub type Result<T> = std::result::Result<T, CoreError>;
