//! 启动命令行安全构造辅助：危险 JVM 参数阻断、字面占位符替换、日志脱敏。
//! 供 LaunchProvider worker 复用；不含进程 spawn。

use std::collections::BTreeMap;

pub const BLOCKED_JVM_FLAGS: &[&str] = &[
    "-jar",
    "-cp",
    "-classpath",
    "--class-path",
    "-javaagent",
    "--module-path",
    "-Xmx",
    "-Xms",
    "--accessToken",
    "--access_token",
    "--refreshToken",
    "--refresh_token",
];

fn is_blocked_flag(token: &str) -> bool {
    BLOCKED_JVM_FLAGS.iter().any(|f| token == *f)
        || token.starts_with("-Xmx")
        || token.starts_with("-Xms")
}

/// 解析用户在实例设置中输入的 JVM 参数；仅接受以 `-` 开头的开关，
/// 阻断会覆盖启动器内存/类路径/agent 的危险参数，并跳过其独立值。
pub fn parse_user_jvm_args(input: &str) -> (Vec<String>, Vec<String>) {
    let mut accepted = Vec::new();
    let mut ignored = Vec::new();
    let mut iter = input.split_whitespace().peekable();
    while let Some(tok) = iter.next() {
        if !tok.starts_with('-') {
            ignored.push(tok.to_owned());
            continue;
        }
        if is_blocked_flag(tok) {
            ignored.push(tok.to_owned());
            // 若下一个 token 不是开关，则它是该参数的值，一并丢弃。
            if let Some(next) = iter.peek() {
                if !next.starts_with('-') {
                    ignored.push(iter.next().unwrap().to_owned());
                }
            }
            continue;
        }
        accepted.push(tok.to_owned());
    }
    (accepted, ignored)
}

/// 字面替换 `${key}`（不使用正则，避免 `$` 特殊语义）。
pub fn substitute(template: &str, vars: &BTreeMap<&str, String>) -> String {
    let mut out = template.to_owned();
    for (k, v) in vars {
        out = out.replace(&format!("${{{k}}}"), v);
    }
    out
}

/// 构造 classpath（Windows `;`，其他 `:`）。
pub fn join_classpath(entries: &[String]) -> String {
    let sep = if cfg!(windows) { ';' } else { ':' };
    entries.join(&sep.to_string())
}

/// 脱敏启动日志与 commandPreview：已知密钥、Bearer、JWT 与 `--accessToken`/`--refreshToken`。
pub fn redact_launch_text(text: &str, known_secrets: &[String]) -> String {
    let mut out = text.to_owned();
    let mut secrets: Vec<String> = known_secrets
        .iter()
        .filter(|s| s.len() >= 6)
        .cloned()
        .collect();
    for token in out.split_whitespace() {
        if token.len() > 40
            && token.starts_with("eyJ")
            && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            secrets.push(token.to_owned());
        }
    }
    for secret in secrets {
        out = out.replace(&secret, "<REDACTED>");
    }
    let mut result = String::with_capacity(out.len());
    let mut chars = out.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '-' && chars.peek() == Some(&'-') {
            let mut flag = String::from("--");
            chars.next();
            while let Some(&ch) = chars.peek() {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    flag.push(ch);
                    chars.next();
                } else {
                    break;
                }
            }
            let lf = flag.to_ascii_lowercase();
            if lf.contains("accesstoken")
                || lf.contains("access_token")
                || lf.contains("refreshtoken")
                || lf.contains("refresh_token")
                || lf.contains("devicecode")
                || lf.contains("idtoken")
                || lf.contains("identitytoken")
            {
                // 跳过之后的敏感值（空格或 = 分隔）
                let mut look = chars.clone();
                while look.peek().map(|ch| *ch == ' ').unwrap_or(false) {
                    look.next();
                }
                if look.peek() == Some(&'=') {
                    look.next();
                }
                let mut value = String::new();
                while let Some(&ch) = look.peek() {
                    if ch.is_whitespace() {
                        break;
                    }
                    value.push(ch);
                    look.next();
                }
                if !value.is_empty() {
                    for _ in 0..value.chars().count() {
                        chars.next();
                    }
                    result.push_str(&flag);
                    result.push_str(" <REDACTED>");
                    continue;
                }
            }
            result.push_str(&flag);
            continue;
        }
        result.push(c);
    }
    // Bearer <token>
    let mut final_out = result;
    if let Some(pos) = final_out.to_ascii_lowercase().find("bearer ") {
        let start = pos + 7;
        let rest = &final_out[start..];
        let len = rest.split_whitespace().next().map(|s| s.len()).unwrap_or(0);
        if len >= 6 {
            final_out.replace_range(start..start + len, "<REDACTED>");
        }
    }
    final_out
}

/// 启动前 fail-closed 检查：预览文本绝不能出现访问令牌。
pub fn assert_safe_preview(preview: &str, access_token: &str) -> bool {
    !access_token.is_empty() && !preview.contains(access_token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_dangerous_jvm_flags() {
        let (ok, ignored) = parse_user_jvm_args(
            "-XX:+UseG1GC -Xmx8192M -Dfoo=bar -cp /evil -jar evil.jar --accessToken LEAK",
        );
        assert_eq!(ok, vec!["-XX:+UseG1GC", "-Dfoo=bar"]);
        assert_eq!(
            ignored,
            vec!["-Xmx8192M", "-cp", "/evil", "-jar", "evil.jar", "--accessToken", "LEAK"]
        );
    }

    #[test]
    fn literal_substitution_preserves_dollar() {
        let mut vars = BTreeMap::new();
        vars.insert("auth_player_name", "Steve".to_owned());
        assert_eq!(
            substitute("--username ${auth_player_name} $not_a_var", &vars),
            "--username Steve $not_a_var"
        );
    }

    #[test]
    fn redacts_tokens_and_jwt() {
        let s = redact_launch_text(
            "--accessToken SUPERSECRET123 --refreshToken REFRESHME999 Bearer ABCDEF123456 eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig",
            &["SUPERSECRET123".into(), "REFRESHME999".into()],
        );
        assert!(!s.contains("SUPERSECRET123"));
        assert!(!s.contains("REFRESHME999"));
        assert!(!s.contains("ABCDEF123456"));
        assert!(!s.contains("eyJhbGci"));
        assert!(assert_safe_preview(&s, "SUPERSECRET123"));
    }
}
