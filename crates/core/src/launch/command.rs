//! Java 命令行构造：占位符替换、自定义 JVM 参数安全过滤、预览脱敏与引号边界。
//! 只构造 `Vec<OsString>` 交给 `std::process::Command::args`，绝不经过 shell 或拼接执行。

use crate::constants::{LAUNCHER_NAME, LAUNCHER_VERSION};
use crate::error::{CoreError, Result};
use crate::http::redact_secrets;
use crate::launch::{LaunchIdentity, ResolvedLaunchData};
use crate::model::Instance;
use crate::paths::LauncherPaths;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const MAX_PREVIEW_CHARS: usize = 4000;
const MAX_USER_JVM_CHARS: usize = 2000;
const MAX_USER_JVM_TOKENS: usize = 128;
const MAX_TOKEN_CHARS: usize = 1024;

pub(crate) struct BuildInput<'a> {
    pub java_exe: &'a Path,
    pub resolved: &'a ResolvedLaunchData,
    pub paths: &'a LauncherPaths,
    pub game_dir: &'a Path,
    pub instance: &'a Instance,
    pub identity: &'a LaunchIdentity,
    /// 仅 Microsoft 分支注入；离线分支强制忽略此值。
    pub client_id: &'a str,
    pub is_windows: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct BuiltCommand {
    pub java_exe: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    /// 仅用于 redacted 显示，绝不用于执行。
    pub preview: String,
    pub warnings: Vec<String>,
}

/// 可靠的双引号/反斜杠分词器：支持 `-Dfoo="bar baz"`、`\"`、`\\`；
/// 未闭合引号、控制字符或过长输入直接拒绝。
pub(crate) fn tokenize_jvm_args(raw: &str) -> Result<Vec<String>> {
    if raw.chars().count() > MAX_USER_JVM_CHARS {
        return Err(CoreError::LimitExceeded("自定义 JVM 参数过长".into()));
    }
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CoreError::Path("自定义 JVM 参数包含控制字符".into()));
    }
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut quote = false;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if quote {
            if ch == '\\' {
                match chars.peek().copied() {
                    Some('"') | Some('\\') => {
                        cur.push(chars.next().unwrap());
                        continue;
                    }
                    _ => {}
                }
            }
            if ch == '"' {
                quote = false;
                continue;
            }
            cur.push(ch);
            continue;
        }
        match ch {
            '"' => {
                quote = true;
                started = true;
            }
            '\\' => match chars.peek().copied() {
                Some('"') | Some('\\') | Some(' ') | Some('\t') => {
                    cur.push(chars.next().unwrap());
                    started = true;
                }
                _ => {
                    cur.push('\\');
                    started = true;
                }
            },
            c if c.is_whitespace() => {
                if started {
                    if cur.chars().count() > MAX_TOKEN_CHARS {
                        return Err(CoreError::LimitExceeded("JVM 参数项过长".into()));
                    }
                    tokens.push(std::mem::take(&mut cur));
                    if tokens.len() > MAX_USER_JVM_TOKENS {
                        return Err(CoreError::LimitExceeded("JVM 参数项数量过多".into()));
                    }
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quote {
        return Err(CoreError::Path("自定义 JVM 参数引号未闭合".into()));
    }
    if started {
        if cur.chars().count() > MAX_TOKEN_CHARS {
            return Err(CoreError::LimitExceeded("JVM 参数项过长".into()));
        }
        tokens.push(cur);
    }
    Ok(tokens)
}

/// 用户自定义 JVM 参数白名单式过滤：只接受无害 `-D` 属性与明确列出的常规 GC 性能参数。
/// 拒绝任意 `-XX` 诊断/写文件/执行型参数、`-Xlog`、启动入口、classpath/代理/argfile 覆盖。
/// 通过 quote-aware tokenizer 支持 `-Dfoo="bar baz"`（属性值空格保留为单个 token）。
/// 返回值：(允许的参数, 被拒绝的参数)。
pub(crate) fn filter_user_jvm_args(raw: &str) -> Result<(Vec<String>, Vec<String>)> {
    let tokens = tokenize_jvm_args(raw)?;
    let mut allowed = Vec::new();
    let mut blocked = Vec::new();
    for tok in tokens {
        if is_safe_user_jvm_arg(&tok) {
            allowed.push(tok);
        } else {
            blocked.push(tok);
        }
    }
    Ok((allowed, blocked))
}

fn is_safe_xx_flag(lower: &str) -> bool {
    const SAFE_XX_EXACT: &[&str] = &[
        "-xx:+useg1gc",
        "-xx:+useparallelgc",
        "-xx:+useserialgc",
        "-xx:+usezgc",
        "-xx:+useshenandoahgc",
        "-xx:+usestringdeduplication",
        "-xx:-usestringdeduplication",
        "-xx:+unlockexperimentalvmoptions",
        "-xx:+disableexplicitgc",
        "-xx:-disableexplicitgc",
        "-xx:+alwayspretouch",
        "-xx:-alwayspretouch",
    ];
    const SAFE_XX_NUMERIC: &[&str] = &[
        "-xx:maxgcpausemillis=",
        "-xx:g1newsizepercent=",
        "-xx:g1maxnewsizepercent=",
        "-xx:g1reservepercent=",
        "-xx:g1heapregionsize=",
        "-xx:newratio=",
        "-xx:survivorratio=",
        "-xx:parallelgcthreads=",
        "-xx:concgcthreads=",
        "-xx:initiatingheapoccupancypercent=",
        "-xx:maxmetaspacesize=",
        "-xx:metaspacesize=",
        "-xx:cicompilercount=",
    ];
    if SAFE_XX_EXACT.contains(&lower) {
        return true;
    }
    for prefix in SAFE_XX_NUMERIC {
        if let Some(val) = lower.strip_prefix(prefix) {
            if val.is_empty() || val.len() > 8 {
                return false;
            }
            let digits = val.trim_end_matches(|c| matches!(c, 'k' | 'm' | 'g'));
            if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            return digits.parse::<u32>().map(|n| n <= 65_536).unwrap_or(false);
        }
    }
    false
}

fn is_safe_user_jvm_arg(tok: &str) -> bool {
    if tok.is_empty() || !tok.starts_with('-') || tok.len() > MAX_TOKEN_CHARS {
        return false;
    }
    let lower = tok.to_ascii_lowercase();
    // `-Dkey` / `-Dkey=value`：属性名受限，值允许空格（由 tokenizer 合并为单 token），
    // 但禁止任何能覆盖 security/classpath/module/log4j/临时目录/诊断配置的属性。
    if let Some(body) = tok.strip_prefix("-D") {
        if body.is_empty() || body.starts_with('-') {
            return false;
        }
        let (key, value) = match body.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (body, None),
        };
        if key.is_empty() || key.len() > 256 {
            return false;
        }
        if key.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '/' | '\\' | ':' | ';' | ',' | '"' | '\'' | '$' | '{' | '}')
        }) {
            return false;
        }
        let kl = key.to_ascii_lowercase();
        const BLOCKED_KEY_PREFIXES: &[&str] = &[
            "jdk.",
            "java.security",
            "java.class.path",
            "java.library.path",
            "java.system.class.loader",
            "java.ext.dirs",
            "java.endorsed.dirs",
            "java.home",
            "java.io.tmpdir",
            "java.protocol.handler.pkgs",
            "java.rmi.server.codebase",
            "java.vm.",
            "java.launcher.",
            "sun.boot.class.path",
            "sun.java.launcher",
            "sun.misc.",
            "log4j.configuration",
            "log4j2.configuration",
            "com.sun.management.",
            "javax.net.ssl.truststore",
            "javax.net.ssl.keystore",
            "user.dir",
            "user.home",
            "file.separator",
            "path.separator",
            "line.separator",
        ];
        const BLOCKED_KEY_PARTS: &[&str] = &[
            "security",
            "policy",
            "agent",
            "classpath",
            "class.loader",
            "module.path",
            "jmx",
            "truststore",
            "keystore",
            "password",
            "token",
            "secret",
            "auth",
            "library.path",
            "separator",
            "argfile",
        ];
        if BLOCKED_KEY_PREFIXES.iter().any(|p| kl.starts_with(p))
            || BLOCKED_KEY_PARTS.iter().any(|p| kl.contains(p))
        {
            return false;
        }
        if let Some(v) = value {
            if v.len() > 900 || v.bytes().any(|b| b < 0x20 || b == 0x7f) {
                return false;
            }
        }
        return true;
    }
    // 仅允许明确列出的常规 GC 性能参数；其他 -XX、-Xlog、-jar、-cp、-javaagent、
    // --module-path、@argfile 等一律拒绝。
    if tok.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    lower.starts_with("-xx:") && is_safe_xx_flag(&lower)
}

/// 判断可信版本 JVM 参数中需要成对消费下一 token 的官方选项（现代 Forge/NeoForge 需要）。
fn is_paired_trusted_jvm_flag(lower: &str) -> bool {
    matches!(
        lower,
        "--module-path"
            | "-p"
            | "--add-opens"
            | "--add-exports"
            | "--add-modules"
            | "--add-reads"
            | "--patch-module"
            | "--upgrade-module-path"
            | "--add-agents"
    )
}

/// 可信版本中禁止出现的未授权启动入口/代理/argfile 覆盖。
fn is_forbidden_trusted_jvm_arg(lower: &str) -> bool {
    const EXACT: &[&str] = &[
        "-jar",
        "-javaagent",
        "--javaagent",
        "-agentlib",
        "--agentlib",
        "-agentpath",
        "--agentpath",
        "-m",
        "--module",
        "-xbootclasspath",
        "-xbootclasspath/a",
        "-xbootclasspath/p",
        "-xshare:dump",
    ];
    const PREFIX: &[&str] = &[
        "-javaagent:",
        "--javaagent=",
        "-agentlib:",
        "--agentlib=",
        "-agentpath:",
        "--agentpath=",
        "-xbootclasspath",
        "-xlog:",
        "@",
    ];
    EXACT.contains(&lower) || PREFIX.iter().any(|p| lower.starts_with(p))
}

fn is_authoritative_jvm_override(lower: &str) -> bool {
    lower.starts_with("-xmx")
        || lower.starts_with("-xms")
        || lower.starts_with("-djava.library.path=")
        || lower.starts_with("-dlog4j.configurationfile=")
}

/// 仅替换精确的 `${key}` 字面量；不递归替换值内容，未解析占位符返回明确错误。
pub(crate) fn substitute(
    template: &str,
    vars: &BTreeMap<String, String>,
    path_value: Option<&Path>,
) -> Result<String> {
    let mut out = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if template[i..].starts_with("${") {
            let close = template[i + 2..]
                .find('}')
                .ok_or_else(|| CoreError::Path("启动参数占位符未闭合".into()))?;
            let key = &template[i + 2..i + 2 + close];
            let value = if key == "path" {
                path_value
                    .map(|p| p.to_string_lossy().into_owned())
                    .ok_or_else(|| CoreError::Path("未解析的启动占位符: ${path}".into()))?
            } else {
                vars.get(key)
                    .cloned()
                    .ok_or_else(|| CoreError::Path("未解析的启动占位符".into()))?
            };
            if value.bytes().any(|b| b < 0x20 || b == 0x7f) {
                return Err(CoreError::Path(format!("启动占位符 ${{{key}}} 的值包含控制字符")));
            }
            out.push_str(&value);
            i += 2 + close + 1;
            continue;
        }
        let ch = template[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if out.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CoreError::Path("启动参数包含控制字符".into()));
    }
    Ok(out)
}

fn launch_vars(input: &BuildInput<'_>) -> Result<BTreeMap<String, String>> {
    let resolved = input.resolved;
    let sep = if input.is_windows { ";" } else { ":" };
    let path_sep = if input.is_windows { "\\" } else { "/" };
    let classpath = resolved
        .classpath
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(sep);
    let uuid = input.identity.uuid_hex();
    let game_assets = if resolved.legacy_assets {
        input.paths.assets_dir().join("virtual").join("legacy")
    } else {
        input.paths.assets_dir().join("objects")
    };
    let mut vars = BTreeMap::new();
    vars.insert("auth_player_name".into(), input.identity.username().to_owned());
    vars.insert("auth_uuid".into(), uuid);
    match input.identity {
        LaunchIdentity::Microsoft(auth) => {
            vars.insert("auth_access_token".into(), auth.access_token.clone());
            vars.insert("auth_session".into(), auth.access_token.clone());
            vars.insert("auth_xuid".into(), auth.xuid.clone().unwrap_or_default());
            vars.insert("clientid".into(), input.client_id.to_owned());
            vars.insert("user_type".into(), "msa".into());
        }
        LaunchIdentity::Offline(_) => {
            // 仅本地单人/有权使用的游戏：空 access token 与 offline/legacy userType，
            // 绝不伪造服务认可的令牌、不注入 clientid/xuid、不绕过在线服务器认证。
            vars.insert("auth_access_token".into(), String::new());
            vars.insert("auth_session".into(), String::new());
            vars.insert("auth_xuid".into(), String::new());
            vars.insert("clientid".into(), String::new());
            vars.insert("user_type".into(), "legacy".into());
        }
    }
    vars.insert("auth_user_properties".into(), "{}".into());
    vars.insert("user_properties".into(), "{}".into());
    vars.insert("assets_root".into(), input.paths.assets_dir().to_string_lossy().into_owned());
    vars.insert("assets_index_name".into(), resolved.asset_index_name.clone());
    vars.insert("game_assets".into(), game_assets.to_string_lossy().into_owned());
    vars.insert("game_directory".into(), input.game_dir.to_string_lossy().into_owned());
    vars.insert("natives_directory".into(), resolved.natives_dir.to_string_lossy().into_owned());
    vars.insert("classpath".into(), classpath);
    vars.insert("classpath_separator".into(), sep.into());
    vars.insert("path_separator".into(), path_sep.into());
    vars.insert("library_directory".into(), input.paths.libraries_dir().to_string_lossy().into_owned());
    vars.insert("launcher_name".into(), LAUNCHER_NAME.into());
    vars.insert("launcher_version".into(), LAUNCHER_VERSION.into());
    vars.insert("version".into(), resolved.id.clone());
    vars.insert("version_name".into(), resolved.id.clone());
    vars.insert("type".into(), resolved.release_type.clone());
    vars.insert("version_type".into(), resolved.release_type.clone());
    vars.insert("resolution_width".into(), input.instance.window_width.to_string());
    vars.insert("resolution_height".into(), input.instance.window_height.to_string());
    Ok(vars)
}

fn valid_main_class(main_class: &str) -> bool {
    if main_class.is_empty() || main_class.len() > 255 {
        return false;
    }
    main_class.split('.').all(|part| {
        !part.is_empty()
            && part.len() <= 96
            && part
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '$'))
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))
    })
}

fn command_secrets(identity: &LaunchIdentity) -> Vec<String> {
    match identity {
        LaunchIdentity::Microsoft(auth) => {
            let mut v = vec![
                auth.access_token.clone(),
                auth.uuid.clone(),
                auth.uuid.replace('-', ""),
            ];
            if let Some(rt) = &auth.refresh_token {
                if rt.len() >= 6 {
                    v.push(rt.clone());
                }
            }
            if let Some(xuid) = &auth.xuid {
                if xuid.len() >= 6 {
                    v.push(xuid.clone());
                }
            }
            v
        }
        LaunchIdentity::Offline(_) => Vec::new(),
    }
}

/// 构造最终 JVM + 游戏参数。trusted（来自已安装版本解析器的）参数与 user 参数严格分开。
pub(crate) fn build_launch_command(input: BuildInput<'_>) -> Result<BuiltCommand> {
    let resolved = input.resolved;
    if !valid_main_class(&resolved.main_class) {
        return Err(CoreError::Path("版本主类名称非法".into()));
    }
    if resolved.classpath.is_empty() {
        return Err(CoreError::Path("版本 classpath 为空".into()));
    }
    let vars = launch_vars(&input)?;
    let secrets = command_secrets(input.identity);
    let mut warnings = Vec::new();
    let mut jvm: Vec<String> = Vec::new();

    let mem = input.instance.memory_mb.clamp(512, 65_536);
    if mem != input.instance.memory_mb {
        warnings.push("实例内存超出安全范围，已按限值调整".into());
    }
    jvm.push(format!("-Xmx{mem}M"));
    jvm.push(format!("-Xms{}M", mem.min(512)));
    if resolved.java_major.unwrap_or(0) >= 9 || !resolved.jvm_arguments.is_empty() {
        for flag in [
            "-XX:+UnlockExperimentalVMOptions",
            "-XX:+UseG1GC",
            "-XX:G1NewSizePercent=20",
            "-XX:G1ReservePercent=20",
            "-XX:MaxGCPauseMillis=50",
            "-XX:G1HeapRegionSize=32M",
        ] {
            // 仅在版本参数与用户参数之前加入；若版本显式指定同名 GC 参数则不覆盖。
            if !resolved.jvm_arguments.iter().any(|a| a == flag) {
                jvm.push(flag.to_owned());
            }
        }
    }
    jvm.push(format!(
        "-Djava.library.path={}",
        resolved.natives_dir.to_string_lossy()
    ));

    // 可选的 log4j 配置文件参数：只允许官方 `-Dlog4j.configurationFile=${path}`。
    if let Some(arg) = &resolved.logging_argument {
        let file = resolved.logging_file.as_ref().ok_or_else(|| {
            CoreError::Path("版本声明了 logging argument 但缺少配置文件".into())
        })?;
        let substituted = substitute(arg, &vars, Some(file))?;
        if !substituted.starts_with("-Dlog4j.configurationFile=")
            || substituted.len() <= "-Dlog4j.configurationFile=".len()
        {
            return Err(CoreError::Path("不安全的 log4j 配置参数".into()));
        }
        jvm.push(substituted);
    } else if resolved.logging_file.is_some() {
        warnings.push("版本未声明 logging argument，已跳过日志配置".into());
    }

    // 版本（可信）JVM 参数：严格保持继承链与 Forge/NeoForge 加载器参数的原始顺序，
    // 允许成对选项与紧随的值、保留重复值；仅跳过由权威入口统一提供的
    // memory/native/classpath/log4j 覆盖，并拒绝未授权启动入口/代理。
    let mut iter = resolved.jvm_arguments.iter();
    while let Some(arg) = iter.next() {
        let lower = arg.to_ascii_lowercase();
        if matches!(lower.as_str(), "-cp" | "-classpath" | "--class-path") {
            // 跳过紧随其后的值（通常是 `${classpath}`），使用下方唯一权威 -cp。
            let _ = iter.next();
            continue;
        }
        if is_authoritative_jvm_override(&lower) {
            continue;
        }
        if is_forbidden_trusted_jvm_arg(&lower) {
            return Err(CoreError::Path("版本 JVM 参数包含未授权的启动入口或代理覆盖".into()));
        }
        let substituted = substitute(arg, &vars, None)?;
        if !substituted.starts_with('-') {
            return Err(CoreError::Path("版本 JVM 参数缺少选项前缀".into()));
        }
        jvm.push(substituted);
        if is_paired_trusted_jvm_flag(&lower) {
            let value_arg = iter
                .next()
                .ok_or_else(|| CoreError::Path("版本 JVM 成对参数缺少值".into()))?;
            if value_arg.starts_with('-') {
                return Err(CoreError::Path("版本 JVM 成对参数的值非法".into()));
            }
            let value = substitute(value_arg, &vars, None)?;
            if value.is_empty() || value.starts_with('-') {
                return Err(CoreError::Path("版本 JVM 成对参数的值非法".into()));
            }
            jvm.push(value);
        }
    }

    // 自定义参数白名单过滤：允许安全 -D/-XX，明确忽略危险项并记录脱敏警告。
    let (user_flags, blocked) = filter_user_jvm_args(&input.instance.jvm_args)?;
    for flag in user_flags {
        jvm.push(flag);
    }
    if !blocked.is_empty() {
        warnings.push(format!("已忽略不安全的 JVM 参数：{}", blocked.join(", ")));
    }

    let classpath_sep = if input.is_windows { ";" } else { ":" };
    jvm.push("-cp".into());
    jvm.push(
        resolved
            .classpath
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(classpath_sep),
    );
    jvm.push(resolved.main_class.clone());

    // 游戏参数按 resolver 解析顺序逐项保留（包括重复值与重复 flags），不做全局去重。
    let mut all_args = jvm;
    for arg in &resolved.game_arguments {
        all_args.push(substitute(arg, &vars, None)?);
    }
    if input.instance.fullscreen && !all_args.iter().any(|a| a == "--fullscreen") {
        all_args.push("--fullscreen".into());
    }

    let preview = build_preview(&all_args, input.is_windows, &secrets)?;
    let warnings = warnings
        .iter()
        .map(|w| redact_for_log(w, &secrets))
        .collect();
    Ok(BuiltCommand {
        java_exe: input.java_exe.to_path_buf(),
        args: all_args.into_iter().map(OsString::from).collect(),
        cwd: input.game_dir.to_path_buf(),
        preview,
        warnings,
    })
}

/// Windows 显示用双引号转义：仅在存在空白/引号/空串时加引号，
/// 并正确加倍引号前的反斜杠与末尾反斜杠。
pub(crate) fn preview_quote(arg: &str, is_windows: bool) -> String {
    if !is_windows {
        if arg.is_empty() || arg.chars().any(|c| c.is_whitespace() || c == '\'' || c == '"' || c == '\\') {
            return format!("'{}'", arg.replace('\'', "'\\''"));
        }
        return arg.to_owned();
    }
    let needs_quote = arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || (c as u32) < 0x20 || (c as u32) == 0x7f);
    if !needs_quote {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        if ch == '"' {
            for _ in 0..backslashes * 2 + 1 {
                out.push('\\');
            }
            out.push('"');
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            out.push(ch);
        }
        backslashes = 0;
    }
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

fn build_preview(args: &[String], is_windows: bool, secrets: &[String]) -> Result<String> {
    // 先脱敏，再拼接/引用/截断，避免 secret 因子截断残留。
    let parts: Vec<String> = args
        .iter()
        .map(|a| preview_quote(&redact_for_log(a, secrets), is_windows))
        .collect();
    let mut preview = parts.join(" ");
    if preview.chars().count() > MAX_PREVIEW_CHARS {
        preview = preview.chars().take(MAX_PREVIEW_CHARS).collect();
        preview.push_str("…[TRUNCATED]");
    }
    if secrets.iter().any(|s| s.len() >= 6 && preview.contains(s.as_str())) {
        return Err(CoreError::Path("启动命令预览脱敏失败，已阻止启动".into()));
    }
    Ok(preview)
}

/// 日志脱敏：复用 http::redact_secrets，并额外处理 accessToken/Bearer/JWT/XBL3 形态。
pub(crate) fn redact_for_log(text: &str, secrets: &[String]) -> String {
    // http::redact_secrets 逐字节转 char，会破坏 UTF-8 中文；
    // 因此先把非 ASCII 字符替换为纯 ASCII 占位标记，调用 redact_secrets 后再还原。
    let mut masked = String::with_capacity(text.len());
    let mut restore: Vec<(String, char)> = Vec::new();
    for ch in text.chars() {
        if ch.is_ascii() {
            masked.push(ch);
        } else {
            let tag = format!("@@STU{:06X}@@", ch as u32);
            restore.push((tag.clone(), ch));
            masked.push_str(&tag);
        }
    }
    let mut out = redact_secrets(&masked, secrets);
    for (tag, ch) in restore {
        out = out.replace(&tag, &ch.to_string());
    }
    let keys = [
        "accessToken",
        "access_token",
        "auth_access_token",
        "auth_session",
        "refreshToken",
        "refresh_token",
        "device_code",
        "id_token",
        "RpsTicket",
        "identityToken",
        "xuid",
        "uuid",
    ];
    for key in keys {
        out = redact_kv(&out, key);
    }
    out = redact_bearer(&out);
    out = redact_jwt(&out);
    out = redact_xbl3(&out);
    for s in secrets {
        if s.len() >= 6 && out.contains(s.as_str()) {
            out = out.replace(s.as_str(), "<REDACTED>");
        }
    }
    out
}

fn redact_kv(input: &str, key: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let lower = input.to_ascii_lowercase();
    let key_lower = key.to_ascii_lowercase();
    let mut i = 0;
    let bytes = input.as_bytes();
    while i < bytes.len() {
        if i + key_lower.len() <= lower.len() && lower[i..].starts_with(&key_lower) {
            let mut j = i + key.len();
            // 允许 key 被引号包裹（JSON 日志形态）。
            if bytes.get(j) == Some(&b'"') || bytes.get(j) == Some(&b'\'') {
                j += 1;
            }
            let mut sep_seen = false;
            while j < bytes.len() && j < i + key.len() + 8 {
                match bytes[j] {
                    b':' | b'=' => sep_seen = true,
                    b' ' | b'\t' if sep_seen => {}
                    b' ' | b'\t' => {}
                    _ => break,
                }
                j += 1;
                if sep_seen && !matches!(bytes.get(j), Some(b' ') | Some(b'\t') | Some(b'"') | Some(b'\'')) {
                    break;
                }
            }
            if sep_seen && j < bytes.len() {
                let mut val_start = j;
                let mut val_end = val_start;
                if bytes.get(val_start) == Some(&b'"') || bytes.get(val_start) == Some(&b'\'') {
                    let quote = bytes[val_start];
                    val_start += 1;
                    val_end = val_start;
                    while val_end < bytes.len() && bytes[val_end] != quote {
                        val_end += 1;
                    }
                    out.push_str(&input[i..val_start]);
                    out.push_str("<REDACTED>");
                    if val_end < bytes.len() {
                        out.push(quote as char);
                    }
                    i = val_end + 1;
                    continue;
                }
                while val_end < bytes.len()
                    && !matches!(bytes[val_end], b' ' | b',' | b';' | b'&' | b'"' | b'\'' | b'\r' | b'\n')
                {
                    val_end += 1;
                }
                if val_end > val_start {
                    out.push_str(&input[i..val_start]);
                    out.push_str("<REDACTED>");
                    i = val_end;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_bearer(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let lower = input.to_ascii_lowercase();
    let mut i = 0;
    while i < input.len() {
        if lower[i..].starts_with("bearer ") {
            let start = i + "bearer ".len();
            let mut end = start;
            while end < input.len() {
                let c = input.as_bytes()[end];
                if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-') {
                    end += 1;
                } else {
                    break;
                }
            }
            if end - start >= 6 {
                out.push_str(&input[i..start]);
                out.push_str("<REDACTED>");
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_jwt(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let bytes = input.as_bytes();
    while i < bytes.len() {
        if input[i..].starts_with("eyJ") {
            let mut end = i;
            let mut dots = 0usize;
            while end < bytes.len() {
                let c = bytes[end];
                if c == b'.' {
                    dots += 1;
                    end += 1;
                } else if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_') {
                    end += 1;
                } else {
                    break;
                }
            }
            if dots == 2 && end - i > 24 {
                out.push_str("<REDACTED>");
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_xbl3(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i..].starts_with("XBL3.0") {
            let mut cursor = i + "XBL3.0".len();
            while cursor < input.len() && matches!(input.as_bytes()[cursor], b' ' | b'\t') {
                cursor += 1;
            }
            if input[cursor..].starts_with("x=") {
                let mut end = cursor + 2;
                while end < input.len()
                    && !matches!(input.as_bytes()[end], b' ' | b'\r' | b'\n' | b'"' | b'\'' | b';')
                {
                    end += 1;
                }
                // 吞掉紧随其后的 `;v=...` 签名片段。
                if input[end..].starts_with(';') {
                    let mut sig = end + 1;
                    while sig < input.len()
                        && !matches!(input.as_bytes()[sig], b' ' | b'\r' | b'\n' | b'"' | b'\'')
                    {
                        sig += 1;
                    }
                    end = sig;
                }
                out.push_str("<REDACTED>");
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
