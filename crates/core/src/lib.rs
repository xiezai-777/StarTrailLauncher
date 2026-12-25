//! StarTrail 核心库：所有平台共享的安全基础设施与跨模块契约。
//! 不依赖 async runtime、浏览器或任何私有代码/资产。

pub mod command;
pub mod auth;
pub mod config;
pub mod constants;
pub mod contracts;
pub mod error;
pub mod hash;
pub mod launch;
pub mod loaders;
pub mod http;
pub mod install;
pub mod java;
pub mod model;
pub mod mods;
pub mod paths;
pub mod secret;
pub mod tasks;
pub mod version;
pub mod ziputil;

pub use error::{CoreError, Result};
