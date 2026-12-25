//! 与参考实现一致的常量与官方端点（不含任何私有代码/资产）。

pub const LAUNCHER_NAME: &str = "StarTrail";
pub const LAUNCHER_VERSION: &str = "0.1.0";
pub const PLACEHOLDER_CF_KEY: &str = "YOUR_CURSEFORGE_API_KEY";
pub const PLACEHOLDER_MS_CLIENT_ID: &str = "YOUR_MICROSOFT_CLIENT_ID";

pub const MOJANG_MANIFEST_URL: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
pub const FABRIC_META: &str = "https://meta.fabricmc.net/v2";
pub const FORGE_MAVEN: &str =
    "https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml";
pub const NEOFORGE_MAVEN: &str =
    "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml";
pub const MODRINTH_API: &str = "https://api.modrinth.com/v2";
pub const MODRINTH_CDN_HOST: &str = "cdn.modrinth.com";
pub const CURSEFORGE_API: &str = "https://api.curseforge.com/v1";
pub const CURSEFORGE_GAME_ID: u32 = 432;

pub const ADOPTIUM_API_ORIGIN: &str = "https://api.adoptium.net";
pub const ADOPTIUM_API_HOST: &str = "api.adoptium.net";
pub const OFFICIAL_DISTRIBUTION_HOSTS: &[&str] = &[
    "api.adoptium.net",
    "github.com",
    "objects.githubusercontent.com",
    "github-releases.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

pub const MS_DEVICE_CODE_URL: &str =
    "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
pub const MS_TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
pub const MS_REVOKE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/revoke";
pub const XBL_AUTH_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
pub const XSTS_AUTH_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
pub const MC_LOGIN_URL: &str = "https://api.minecraftservices.com/authentication/login_with_xbox";
pub const MC_ENTITLEMENTS_URL: &str = "https://api.minecraftservices.com/entitlements/mcstore";
pub const MC_PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";

/// 安全上限常量（与参考 TS 测试保持一致）。
pub const MAX_REDIRECTS: u32 = 5;
pub const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_ZIP_ENTRIES: usize = 20_000;
pub const MAX_ZIP_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_ZIP_FILE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_COMPRESSION_RATIO: u64 = 200;
pub const RATIO_MIN_BYTES: u64 = 1024 * 1024;
pub const MAX_LOGS: usize = 2500;
pub const MAX_LINE_BUFFER: usize = 64 * 1024;
