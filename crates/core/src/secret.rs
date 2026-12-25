//! 凭据字节的防护层（独立模块，仅依赖 std）。
//!
//! 设计目标：Windows 上 `secrets.json` 不以明文落盘，使用当前用户作用域的
//! DPAPI（`CryptProtectData` / `CryptUnprotectData`），并带版本化信封
//! `dpapi:v1:<hex>`；非 Windows 平台**明确不支持 DPAPI**，只提供可测试的
//! `portable:v1:<hex>` 可逆混淆格式，**不提供机密性**（不能称为加密），
//! 调用方必须强制私密文件权限并如实向用户提示“未加密”。
//!
//! 安全策略（fail closed）：
//! - 明文与信封均受 4 MiB 上限约束（DPAPI 密文允许少量固定头部开销）；
//! - 任何非本模块生成的信封格式、截断、篡改、版本不符、平台不符或 DPAPI
//!   不可用，一律返回错误；绝不降级为明文读写；
//! - 错误类型不含任何 payload、系统错误消息或路径，避免泄露秘密；
//! - Windows FFI 严格使用 `extern "system"`、`#[repr(C)] DATA_BLOB`，
//!   只设置 `CRYPTPROTECT_UI_FORBIDDEN`（禁止任何 UI，禁止
//!   `CRYPTPROTECT_LOCAL_MACHINE` 机器范围），并检查返回码 / 指针 / 长度，
//!   对输出缓冲区清零后 `LocalFree`。

use std::error::Error;
use std::fmt;

/// 允许保护的明文最大字节数（4 MiB 硬上限）。
pub const MAX_SECRET_BYTES: usize = 4 * 1024 * 1024;
/// DPAPI / portable 原始载荷的最大字节数：4 MiB + 少量格式与填充开销。
pub const MAX_PAYLOAD_BYTES: usize = MAX_SECRET_BYTES + 4096;
/// 磁盘上版本化信封（ASCII hex）的最大字节数。
pub const MAX_ENVELOPE_BYTES: usize = 32 + 2 * MAX_PAYLOAD_BYTES;

/// Windows 当前用户 DPAPI 信封前缀。
pub const DPAPI_ENVELOPE_PREFIX: &str = "dpapi:v1:";
/// 非 Windows 可测试可逆转义格式前缀（**非加密**，仅用于测试/明确提示）。
pub const PORTABLE_ENVELOPE_PREFIX: &str = "portable:v1:";

/// Win32 错误码是否表明 DPAPI 本身不可用（而非凭据损坏/密钥不匹配）。
/// 仅按数值判断，绝不读取或输出系统错误文本。
#[cfg_attr(not(windows), allow(dead_code))]
fn is_dpapi_unavailable_code(code: u32) -> bool {
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    const ERROR_PROC_NOT_FOUND: u32 = 127;
    matches!(
        code,
        ERROR_ACCESS_DENIED | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_PROC_NOT_FOUND
    )
}

/// 错误类型保持静态、无 payload：无论如何格式化都不会输出凭据内容。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretError {
    /// 明文或信封超出 4 MiB 安全上限。
    TooLarge,
    /// 信封前缀/编码/长度非法，或输入是明文（拒绝明文回退）。
    MalformedEnvelope,
    /// 识别到前缀但版本不支持。
    UnsupportedVersion,
    /// 当前平台不允许该信封格式（例如 Windows 拒绝 portable 明文混淆格式）。
    UnsupportedOnPlatform,
    /// 解密失败、校验失败、信封被篡改或用户 DPAPI 密钥不匹配。
    IntegrityFailure,
    /// Windows DPAPI 不可用或调用失败，已拒绝明文降级。
    DpapiUnavailable,
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            SecretError::TooLarge => "凭据数据超过 4 MiB 安全上限",
            SecretError::MalformedEnvelope => "凭据文件格式非法（拒绝明文或损坏数据）",
            SecretError::UnsupportedVersion => "凭据保护格式版本不支持",
            SecretError::UnsupportedOnPlatform => "当前平台不允许该凭据格式（拒绝安全降级）",
            SecretError::IntegrityFailure => "凭据完整性校验失败或无法解密（可能被篡改或密钥不匹配）",
            SecretError::DpapiUnavailable => "Windows DPAPI 不可用（已拒绝明文保存）",
        };
        f.write_str(msg)
    }
}

impl Error for SecretError {}

pub type Result<T> = std::result::Result<T, SecretError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionKind {
    /// Windows DPAPI，当前用户作用域，真实加密。
    DpapiCurrentUser,
    /// 非 Windows 的可逆混淆，**没有机密性**，仅测试与明确提示用。
    PortableUnencrypted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectionStatus {
    pub kind: ProtectionKind,
    /// 是否提供真实加密。非 Windows 必须为 false。
    pub encrypted: bool,
    /// 本平台 `protect_secret_bytes` 写出的信封前缀。
    pub envelope_prefix: &'static str,
}

/// 当前平台提供的保护能力（诚实报告，不伪称加密）。
pub fn protection_status() -> ProtectionStatus {
    #[cfg(windows)]
    {
        ProtectionStatus {
            kind: ProtectionKind::DpapiCurrentUser,
            encrypted: true,
            envelope_prefix: DPAPI_ENVELOPE_PREFIX,
        }
    }
    #[cfg(not(windows))]
    {
        ProtectionStatus {
            kind: ProtectionKind::PortableUnencrypted,
            encrypted: false,
            envelope_prefix: PORTABLE_ENVELOPE_PREFIX,
        }
    }
}

/// Windows 上运行时 DPAPI 是否可用；非 Windows 恒为 false。
pub fn is_dpapi_available() -> bool {
    #[cfg(windows)]
    {
        dpapi::is_available()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 粗略判断文件是否为本模块写出的版本化信封（只检查前缀，不验证内容）。
/// Store 迁移旧明文时用它区分“受保护信封”与“历史明文 JSON”。
pub fn is_protected_envelope(bytes: &[u8]) -> bool {
    bytes.starts_with(DPAPI_ENVELOPE_PREFIX.as_bytes())
        || bytes.starts_with(PORTABLE_ENVELOPE_PREFIX.as_bytes())
}

/// 保护凭据字节，返回可直接原子写入文件的 ASCII 信封字节。
///
/// - Windows：`dpapi:v1:<hex>`，DPAPI 当前用户作用域加密；
/// - 非 Windows：`portable:v1:<hex>`，**不是加密**，调用方必须保证 0600 并向用户提示未加密。
pub fn protect_secret_bytes(plain: &[u8]) -> Result<Vec<u8>> {
    Ok(protect_envelope(plain)?.into_bytes())
}

/// 解包并校验信封，返回原始凭据字节；任何异常均 fail closed。
pub fn unprotect_secret_bytes(envelope: &[u8]) -> Result<Vec<u8>> {
    if envelope.len() > MAX_ENVELOPE_BYTES {
        return Err(SecretError::TooLarge);
    }
    let text = std::str::from_utf8(envelope).map_err(|_| SecretError::MalformedEnvelope)?;
    let (prefix, hex_body) = split_envelope(text)?;

    match prefix {
        DPAPI_ENVELOPE_PREFIX => {
            #[cfg(windows)]
            {
                dpapi::unprotect_dpapi(hex_body)
            }
            #[cfg(not(windows))]
            {
                let _ = hex_body;
                Err(SecretError::DpapiUnavailable)
            }
        }
        PORTABLE_ENVELOPE_PREFIX => {
            #[cfg(windows)]
            {
                // 禁止把非加密格式当作 Windows 凭据存储，防止降级。
                let _ = hex_body;
                Err(SecretError::UnsupportedOnPlatform)
            }
            #[cfg(not(windows))]
            {
                let payload = hex_decode(hex_body, MAX_PAYLOAD_BYTES)?;
                portable_decode(&payload, MAX_SECRET_BYTES)
            }
        }
        _ => Err(SecretError::UnsupportedVersion),
    }
}

/// 内部统一入口：返回 ASCII 信封字符串。
fn protect_envelope(plain: &[u8]) -> Result<String> {
    if plain.len() > MAX_SECRET_BYTES {
        return Err(SecretError::TooLarge);
    }
    #[cfg(windows)]
    {
        dpapi::protect_dpapi(plain)
    }
    #[cfg(not(windows))]
    {
        let payload = portable_encode(plain)?;
        Ok(format!("{}{}", PORTABLE_ENVELOPE_PREFIX, hex_encode(&payload)))
    }
}

/// 仅允许两个已知版本前缀，其余（包括历史明文 JSON）全部拒绝。
fn split_envelope(text: &str) -> Result<(&'static str, &str)> {
    for prefix in [DPAPI_ENVELOPE_PREFIX, PORTABLE_ENVELOPE_PREFIX] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return Ok((prefix, rest));
        }
    }
    if text.starts_with("dpapi:") || text.starts_with("portable:") {
        return Err(SecretError::UnsupportedVersion);
    }
    Err(SecretError::MalformedEnvelope)
}

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(input: &str, max_bytes: usize) -> Result<Vec<u8>> {
    if input.is_empty() || input.len() % 2 != 0 || input.len() / 2 > max_bytes {
        return Err(SecretError::MalformedEnvelope);
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_val(pair[0]).ok_or(SecretError::MalformedEnvelope)?;
        let lo = hex_val(pair[1]).ok_or(SecretError::MalformedEnvelope)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 用 volatile 写入清零，避免编译器把清理优化掉。
unsafe fn zeroize_slice(bytes: &mut [u8]) {
    for slot in bytes.iter_mut() {
        std::ptr::write_volatile(slot as *mut u8, 0u8);
    }
}

// ---------------------------------------------------------------------------
// 非 Windows 可测试可逆转义：明确**不是加密**，仅用于测试与非 Windows 私密文件提示。
// 载荷布局：magic(4) + len_le_u32(4) + fnv1a_le_u32(4) + XOR 变换后的明文字节。
// FNV-1a 仅用于发现截断/意外损坏，不具备抗篡改能力。
// ---------------------------------------------------------------------------

const PORTABLE_MAGIC: &[u8; 4] = b"STRP";

fn portable_mask(index: usize) -> u8 {
    0xa5u8 ^ (index as u8).wrapping_mul(0x1d).wrapping_add((index >> 8) as u8)
}

fn portable_fnv1a(bytes: &[u8]) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn portable_encode(plain: &[u8]) -> Result<Vec<u8>> {
    if plain.len() > MAX_SECRET_BYTES {
        return Err(SecretError::TooLarge);
    }
    let len = u32::try_from(plain.len()).map_err(|_| SecretError::TooLarge)?;
    let checksum = portable_fnv1a(plain);
    let mut out = Vec::with_capacity(12 + plain.len());
    out.extend_from_slice(PORTABLE_MAGIC);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    for (i, &b) in plain.iter().enumerate() {
        out.push(b ^ portable_mask(i));
    }
    Ok(out)
}

fn portable_decode(payload: &[u8], max_plain: usize) -> Result<Vec<u8>> {
    if payload.len() < 12 || &payload[..4] != PORTABLE_MAGIC {
        return Err(SecretError::MalformedEnvelope);
    }
    let declared_len = u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize;
    let checksum = u32::from_le_bytes(payload[8..12].try_into().unwrap());
    let body = &payload[12..];
    if declared_len != body.len() || declared_len > max_plain {
        return Err(SecretError::IntegrityFailure);
    }
    let mut plain = Vec::with_capacity(declared_len);
    for (i, &b) in body.iter().enumerate() {
        plain.push(b ^ portable_mask(i));
    }
    if portable_fnv1a(&plain) != checksum {
        unsafe { zeroize_slice(&mut plain) };
        return Err(SecretError::IntegrityFailure);
    }
    Ok(plain)
}

// ---------------------------------------------------------------------------
// Windows：最小 DPAPI FFI，严格 ABI，current-user scope，无 UI。
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod dpapi {
    use super::{
        hex_encode, zeroize_slice, SecretError, Result, DPAPI_ENVELOPE_PREFIX, MAX_PAYLOAD_BYTES,
        MAX_SECRET_BYTES,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// `CRYPTPROTECT_UI_FORBIDDEN`：禁止任何提示界面。
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x0000_0001;
    /// `CRYPTPROTECT_LOCAL_MACHINE`：机器范围，**绝不设置**。
    const CRYPTPROTECT_LOCAL_MACHINE: u32 = 0x0000_0004;
    const _: () = assert!(CRYPTPROTECT_UI_FORBIDDEN & CRYPTPROTECT_LOCAL_MACHINE == 0);

    /// 应用域分离熵（仅用于区分 StarTrail 数据；不是用户秘密）。
    const ENTROPY: &[u8] = b"startrail-core:dpapi:v1:current-user";

    /// 精确匹配 Win32 `DATA_BLOB { DWORD cbData; BYTE *pbData; }`。
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    impl DataBlob {
        const fn empty() -> Self {
            Self {
                cb_data: 0,
                pb_data: null_mut(),
            }
        }
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            p_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            p_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
        fn GetLastError() -> u32;
    }

    /// 一旦观察到 DPAPI 不可用，后续调用直接失败关闭。
    static AVAILABLE: AtomicBool = AtomicBool::new(true);

    pub(super) fn is_available() -> bool {
        AVAILABLE.load(Ordering::SeqCst)
    }

    fn entropy_blob() -> DataBlob {
        DataBlob {
            cb_data: ENTROPY.len() as u32,
            pb_data: ENTROPY.as_ptr().cast_mut(),
        }
    }

    /// 分类 FFI 失败；绝不读取/返回任何系统错误文本或数据内容。
    /// `code` 必须在同一次 FFI 调用所在的 unsafe 块内立即捕获，
    /// 否则随后的 LocalFree 等 Win32 调用可能覆盖 GetLastError。
    fn classify_failure(code: u32, default_err: SecretError) -> SecretError {
        if super::is_dpapi_unavailable_code(code) {
            AVAILABLE.store(false, Ordering::SeqCst);
            SecretError::DpapiUnavailable
        } else {
            default_err
        }
    }

    /// `p_data_out.pbData` 由 Crypt32 通过 LocalAlloc 分配，必须 LocalFree。
    /// 清零长度受 max_zero 限制，避免恶意/异常 cbData 造成越界写。
    unsafe fn free_output_blob(blob: &mut DataBlob, max_zero: usize) {
        if blob.pb_data.is_null() {
            blob.cb_data = 0;
            return;
        }
        let len = (blob.cb_data as usize).min(max_zero);
        if len > 0 {
            zeroize_slice(std::slice::from_raw_parts_mut(blob.pb_data, len));
        }
        let _ = LocalFree(blob.pb_data.cast::<c_void>());
        blob.pb_data = null_mut();
        blob.cb_data = 0;
    }

    /// 对输出 DATA_BLOB 做非空、长度边界检查并编码为信封。
    fn encode_output_blob(blob: &DataBlob, max_bytes: usize, prefix: &str) -> Result<String> {
        if blob.pb_data.is_null() || blob.cb_data == 0 {
            return Err(SecretError::IntegrityFailure);
        }
        let len = blob.cb_data as usize;
        if len > max_bytes {
            return Err(SecretError::TooLarge);
        }
        let raw = unsafe { std::slice::from_raw_parts(blob.pb_data, len) };
        Ok(format!("{}{}", prefix, hex_encode(raw)))
    }

    pub(super) fn protect_dpapi(plain: &[u8]) -> Result<String> {
        if plain.len() > MAX_SECRET_BYTES {
            return Err(SecretError::TooLarge);
        }
        if !is_available() {
            return Err(SecretError::DpapiUnavailable);
        }
        let input = DataBlob {
            cb_data: u32::try_from(plain.len()).map_err(|_| SecretError::TooLarge)?,
            pb_data: plain.as_ptr().cast_mut(),
        };
        let entropy = entropy_blob();
        let mut output = DataBlob::empty();
        // 仅 CRYPTPROTECT_UI_FORBIDDEN；无 LOCAL_MACHINE，无 prompt struct。
        let (ok, code) = unsafe {
            let ok = CryptProtectData(
                &input,
                null(),
                &entropy,
                null_mut(),
                null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            );
            (ok, if ok == 0 { GetLastError() } else { 0 })
        };
        // input 不拥有内存，无需释放。
        let out = if ok == 0 {
            Err(classify_failure(code, SecretError::DpapiUnavailable))
        } else {
            encode_output_blob(&output, MAX_PAYLOAD_BYTES, DPAPI_ENVELOPE_PREFIX)
        };
        unsafe { free_output_blob(&mut output, MAX_PAYLOAD_BYTES) };
        out
    }

    pub(super) fn unprotect_dpapi(hex_body: &str) -> Result<Vec<u8>> {
        if !is_available() {
            return Err(SecretError::DpapiUnavailable);
        }
        let mut cipher = super::hex_decode(hex_body, MAX_PAYLOAD_BYTES)?;
        if cipher.is_empty() {
            return Err(SecretError::MalformedEnvelope);
        }
        let input = DataBlob {
            cb_data: u32::try_from(cipher.len()).map_err(|_| SecretError::TooLarge)?,
            pb_data: cipher.as_mut_ptr(),
        };
        let entropy = entropy_blob();
        let mut descr: *mut u16 = null_mut();
        let mut output = DataBlob::empty();
        let (ok, code) = unsafe {
            let ok = CryptUnprotectData(
                &input,
                &mut descr,
                &entropy,
                null_mut(),
                null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            );
            (ok, if ok == 0 { GetLastError() } else { 0 })
        };
        unsafe { zeroize_slice(&mut cipher) };
        if !descr.is_null() {
            // 本模块传入 null 描述符，正常不会返回；防御性释放以免泄漏。
            unsafe { let _ = LocalFree(descr.cast::<c_void>()); }
        }
        let out = if ok == 0 {
            Err(classify_failure(code, SecretError::IntegrityFailure))
        } else {
            copy_output_blob(&output)
        };
        unsafe { free_output_blob(&mut output, MAX_SECRET_BYTES) };
        out
    }

    fn copy_output_blob(blob: &DataBlob) -> Result<Vec<u8>> {
        let len = blob.cb_data as usize;
        if len > MAX_SECRET_BYTES {
            return Err(SecretError::TooLarge);
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        if blob.pb_data.is_null() {
            return Err(SecretError::IntegrityFailure);
        }
        let mut plain = Vec::with_capacity(len);
        plain.extend_from_slice(unsafe { std::slice::from_raw_parts(blob.pb_data, len) });
        Ok(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] = b"fake-secret-placeholder-for-tests-0001";

    fn envelope_bytes(plain: &[u8]) -> Vec<u8> {
        protect_secret_bytes(plain).unwrap()
    }

    fn envelope_as_str(bytes: &[u8]) -> &str {
        std::str::from_utf8(bytes).unwrap()
    }

    #[test]
    fn platform_status_is_honest() {
        let status = protection_status();
        #[cfg(windows)]
        {
            assert_eq!(status.kind, ProtectionKind::DpapiCurrentUser);
            assert!(status.encrypted);
            assert!(is_dpapi_available());
            assert_eq!(status.envelope_prefix, DPAPI_ENVELOPE_PREFIX);
        }
        #[cfg(not(windows))]
        {
            assert_eq!(status.kind, ProtectionKind::PortableUnencrypted);
            assert!(!status.encrypted);
            assert!(!is_dpapi_available());
            assert_eq!(status.envelope_prefix, PORTABLE_ENVELOPE_PREFIX);
        }
    }

    #[test]
    fn roundtrip_current_platform() {
        let env = envelope_bytes(SAMPLE);
        assert!(is_protected_envelope(&env));
        assert!(envelope_as_str(&env).starts_with(protection_status().envelope_prefix));
        assert_eq!(unprotect_secret_bytes(&env).unwrap(), SAMPLE);
    }

    #[test]
    fn roundtrip_empty_and_binary() {
        for sample in [&b""[..], &[0u8, 1, 2, 255, 0x0a, 0x0d][..], &b"\0\0\0"[..]] {
            let env = envelope_bytes(sample);
            assert_eq!(unprotect_secret_bytes(&env).unwrap(), sample);
        }
    }

    #[test]
    fn portable_transform_roundtrip_and_integrity() {
        let raw = portable_encode(SAMPLE).unwrap();
        assert_eq!(&raw[..4], b"STRP");
        assert_eq!(u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize, SAMPLE.len());
        assert_eq!(portable_decode(&raw, MAX_SECRET_BYTES).unwrap(), SAMPLE);

        // 篡改一个密文字节（长度不变）应被校验和捕获。
        let mut tampered = raw.clone();
        tampered[12] ^= 0x01;
        assert_eq!(portable_decode(&tampered, MAX_SECRET_BYTES), Err(SecretError::IntegrityFailure));

        // 截断应失败而不越界。
        assert_eq!(portable_decode(&raw[..raw.len() - 1], MAX_SECRET_BYTES), Err(SecretError::IntegrityFailure));
        assert_eq!(portable_decode(&raw[..11], MAX_SECRET_BYTES), Err(SecretError::MalformedEnvelope));

        // 混淆输出里不应直接出现字面明文（注意：这不是加密）。
        assert!(!raw.windows(SAMPLE.len()).any(|w| w == SAMPLE));
    }

    #[test]
    fn envelope_parse_malformed_and_version() {
        assert_eq!(unprotect_secret_bytes(b""), Err(SecretError::MalformedEnvelope));
        assert_eq!(
            unprotect_secret_bytes(br#"{"cfApiKey":"leaked"}"#),
            Err(SecretError::MalformedEnvelope)
        );
        assert_eq!(
            unprotect_secret_bytes(b"dpapi:v2:616263"),
            Err(SecretError::UnsupportedVersion)
        );
        assert_eq!(
            unprotect_secret_bytes(b"portable:v9:616263"),
            Err(SecretError::UnsupportedVersion)
        );
        // dpapi 前缀在非 Windows 上直接因平台不支持而失败，在 Windows 上由 hex 解析拒绝。
        #[cfg(windows)]
        {
            assert_eq!(unprotect_secret_bytes(b"dpapi:v1:"), Err(SecretError::MalformedEnvelope));
            assert_eq!(unprotect_secret_bytes(b"dpapi:v1:abc"), Err(SecretError::MalformedEnvelope));
            assert_eq!(unprotect_secret_bytes(b"dpapi:v1:zz"), Err(SecretError::MalformedEnvelope));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(unprotect_secret_bytes(b"dpapi:v1:"), Err(SecretError::DpapiUnavailable));
            assert_eq!(unprotect_secret_bytes(b"dpapi:v1:abc"), Err(SecretError::DpapiUnavailable));
            assert_eq!(unprotect_secret_bytes(b"dpapi:v1:zz"), Err(SecretError::DpapiUnavailable));
        }
        assert_eq!(unprotect_secret_bytes(&[0xff, 0xfe, 0x00]), Err(SecretError::MalformedEnvelope));
        assert!(!is_protected_envelope(br#"{"cfApiKey":"x"}"#));
        assert!(is_protected_envelope(b"dpapi:v1:00"));
        assert!(is_protected_envelope(b"portable:v1:00"));
    }

    #[test]
    fn cap_and_oversized_inputs_fail_closed() {
        let too_big = vec![b'x'; MAX_SECRET_BYTES + 1];
        assert_eq!(protect_secret_bytes(&too_big), Err(SecretError::TooLarge));
        assert_eq!(portable_encode(&too_big), Err(SecretError::TooLarge));

        let at_limit = vec![0x5a; MAX_SECRET_BYTES];
        let env = protect_secret_bytes(&at_limit).unwrap();
        assert_eq!(unprotect_secret_bytes(&env).unwrap(), at_limit);

        // 超大信封必须在分配/解码前直接拒绝。
        let huge = format!("{}00", "a".repeat(MAX_ENVELOPE_BYTES + 1));
        assert_eq!(unprotect_secret_bytes(huge.as_bytes()), Err(SecretError::TooLarge));
    }

    #[test]
    fn dpapi_unavailable_codes_are_classified_without_system_text() {
        for unavailable in [2u32, 3, 5, 127] {
            assert!(is_dpapi_unavailable_code(unavailable));
        }
        for integrity in [0u32, 13, 87, 2147483648] {
            assert!(!is_dpapi_unavailable_code(integrity));
        }
    }

    #[test]
    fn errors_never_contain_payload() {
        let marker = b"SUPER_SECRET_DO_NOT_LEAK_99887766";
        let msg = format!("{}", protect_secret_bytes(&vec![b'A'; MAX_SECRET_BYTES + 1]).unwrap_err());
        assert!(!msg.contains("SUPER_SECRET"));
        assert!(!msg.contains('A'));
        let err = unprotect_secret_bytes(marker).unwrap_err();
        assert!(!format!("{err:?} {err}").contains("SUPER_SECRET"));
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_rejects_dpapi_envelope_and_accepts_portable() {
        let payload = portable_encode(SAMPLE).unwrap();
        let env = format!("{}{}", PORTABLE_ENVELOPE_PREFIX, hex_encode(&payload));
        assert_eq!(unprotect_secret_bytes(env.as_bytes()).unwrap(), SAMPLE);

        let dpapi_env = format!("{}00", DPAPI_ENVELOPE_PREFIX);
        assert_eq!(unprotect_secret_bytes(dpapi_env.as_bytes()), Err(SecretError::DpapiUnavailable));
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_portable_and_plaintext() {
        let payload = portable_encode(SAMPLE).unwrap();
        let env = format!("{}{}", PORTABLE_ENVELOPE_PREFIX, hex_encode(&payload));
        assert_eq!(unprotect_secret_bytes(env.as_bytes()), Err(SecretError::UnsupportedOnPlatform));
        assert_eq!(
            unprotect_secret_bytes(br#"{"cfApiKey":"fake"}"#),
            Err(SecretError::MalformedEnvelope)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_dpapi_roundtrip_with_fake_literal_fixture() {
        // 仅为测试的假字面秘密，不是任何真实凭据。
        const FAKE_SECRET: &[u8] = b"startrail-windows-dpapi-test-fake-secret-42";
        let env = protect_secret_bytes(FAKE_SECRET).expect("DPAPI protect should succeed");
        let text = envelope_as_str(&env);
        assert!(text.starts_with(DPAPI_ENVELOPE_PREFIX));
        assert!(text[DPAPI_ENVELOPE_PREFIX.len()..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(unprotect_secret_bytes(&env).unwrap(), FAKE_SECRET);

        // 篡改密文 hex（翻转一位）必须失败关闭。
        let mut tampered = text.as_bytes().to_vec();
        let last = tampered.len() - 1;
        tampered[last] = if tampered[last] == b'0' { b'1' } else { b'0' };
        assert!(unprotect_secret_bytes(&tampered).is_err());
    }
}
