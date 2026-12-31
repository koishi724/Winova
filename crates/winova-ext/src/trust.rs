//! Trust badges, Ed25519 per-version certification signing/verification, and
//! local whitelist (`docs/extensions.md` §2, §10, §13 #6-#9).
//!
//! Hard rules:
//! - "已认证" (`TrustBadge::Certified`) is strictly verified against an Ed25519
//!   signature over `(id, version, sha256)` — self-declared fields in
//!   `manifest.json` are NEVER trusted.
//! - Upgrading `version` or modifying any package byte immediately invalidates
//!   the signature until the maintainer re-verifies and re-signs the new tuple.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

/// Four distinct trust labels (`docs/extensions.md` §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustBadge {
    /// Maintainer or maintainer-vouched friend/core author, verified by Ed25519.
    /// The ONLY badge allowed to render a solid green shield.
    Certified,
    /// Source reviewed by maintainer/AI reviewer (neutral text tag, no shield).
    Reviewed,
    /// Passed automated `--ext-scan` only (neutral text tag, no shield).
    Scanned,
    /// Local install or user-whitelisted local source (machine-local only).
    LocalTrust,
}

impl TrustBadge {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Certified => "已认证",
            Self::Reviewed => "已审阅",
            Self::Scanned => "已扫描",
            Self::LocalTrust => "本地信任",
        }
    }

    pub fn allow_green_shield(self) -> bool {
        matches!(self, Self::Certified)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceVisibility {
    #[default]
    Public,
    /// Closed-source distribution whose source was privately reviewed by maintainer.
    MaintainerOnly,
}

impl SourceVisibility {
    pub fn disclosure_zh(self) -> Option<&'static str> {
        match self {
            Self::Public => None,
            Self::MaintainerOnly => Some("闭源 · 源码仅限维护者审阅"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexFile {
    pub schema: u32,
    #[serde(default)]
    pub extensions: Vec<IndexEntry>,
    #[serde(default)]
    pub revoked: Vec<RevokedEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexEntry {
    pub id: String,
    pub version: String,
    pub abi: u32,
    pub min_shell: String,
    pub download: String,
    pub sha256: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub source_visibility: SourceVisibility,
    #[serde(default)]
    pub paid: bool,
    #[serde(default)]
    pub pricing_note: String,
    #[serde(default)]
    pub trust: TrustRecord,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrustRecord {
    #[serde(default)]
    pub scanned: Option<String>,
    #[serde(default)]
    pub reviewed: Option<ReviewedRecord>,
    #[serde(default)]
    pub certified: Option<CertifiedSignature>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewedRecord {
    pub by: String,
    pub at: String,
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CertifiedSignature {
    /// Base64-encoded 64-byte Ed25519 signature over `canonical_signing_payload`.
    pub signature: String,
    #[serde(default)]
    pub signed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokedEntry {
    pub id: String,
    pub version: String,
    pub reason: String,
}

/// Local-only trust whitelist (`%LOCALAPPDATA%\Winova\ext-trust.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalTrustStore {
    #[serde(default)]
    pub trusted_sources: Vec<String>,
}

impl LocalTrustStore {
    pub fn path() -> PathBuf {
        crate::registry::base_dir().join("ext-trust.json")
    }

    pub fn load() -> Self {
        fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}

/// Canonical message bytes signed for `(id, version, sha256)`.
pub fn canonical_signing_payload(id: &str, version: &str, sha256: &str) -> Vec<u8> {
    format!(
        "winova-ext-v1\n{}\n{}\n{}\n",
        id.trim(),
        version.trim(),
        sha256.trim().to_ascii_lowercase()
    )
    .into_bytes()
}

/// Generates a fresh Ed25519 keypair using Windows OS CSPRNG (`BCryptGenRandom`).
/// Returns `(private_seed_b64, public_key_b64)`.
pub fn generate_keypair_b64() -> Result<(String, String)> {
    let mut seed = [0u8; 32];
    // SAFETY: `seed` is a 32-byte writable buffer; system-preferred RNG needs no handle.
    let status = unsafe {
        BCryptGenRandom(None, &mut seed, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    if status.is_err() {
        bail!("BCryptGenRandom 失败: {status:?}");
    }
    let signing = SigningKey::from_bytes(&seed);
    let verifying = signing.verifying_key();
    Ok((B64.encode(seed), B64.encode(verifying.as_bytes())))
}

/// Signs `(id, version, sha256)` using a Base64-encoded 32-byte Ed25519 seed.
pub fn sign_certified(
    private_seed_b64: &str,
    id: &str,
    version: &str,
    sha256: &str,
) -> Result<String> {
    let raw = B64
        .decode(private_seed_b64.trim())
        .context("私钥 Base64 解码失败")?;
    let seed: [u8; 32] = raw
        .try_into()
        .map_err(|_| anyhow::anyhow!("私钥必须为 32 字节 Ed25519 seed"))?;
    let key = SigningKey::from_bytes(&seed);
    let msg = canonical_signing_payload(id, version, sha256);
    let sig = key.sign(&msg);
    Ok(B64.encode(sig.to_bytes()))
}

/// Verifies an Ed25519 `Certified` signature bound to `(id, version, sha256)`.
pub fn verify_certified(
    public_key_b64: &str,
    id: &str,
    version: &str,
    sha256: &str,
    signature_b64: &str,
) -> bool {
    let Ok(pk_raw) = B64.decode(public_key_b64.trim()) else {
        return false;
    };
    let Ok(pk_arr): Result<[u8; 32], _> = pk_raw.try_into() else {
        return false;
    };
    let Ok(verifying) = VerifyingKey::from_bytes(&pk_arr) else {
        return false;
    };
    let Ok(sig_raw) = B64.decode(signature_b64.trim()) else {
        return false;
    };
    let Ok(sig_arr): Result<[u8; 64], _> = sig_raw.try_into() else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_arr);
    let msg = canonical_signing_payload(id, version, sha256);
    verifying.verify(&msg, &sig).is_ok()
}

/// Evaluates the effective trust badge for an `IndexEntry` given the embedded
/// maintainer public key. Never trusts unverified claims.
pub fn resolve_index_badge(entry: &IndexEntry, maintainer_pubkey_b64: Option<&str>) -> TrustBadge {
    if let (Some(pubkey), Some(cert)) = (maintainer_pubkey_b64, &entry.trust.certified)
        && verify_certified(pubkey, &entry.id, &entry.version, &entry.sha256, &cert.signature)
    {
        return TrustBadge::Certified;
    }
    if entry.trust.reviewed.is_some() {
        return TrustBadge::Reviewed;
    }
    if entry.trust.scanned.is_some() {
        return TrustBadge::Scanned;
    }
    TrustBadge::LocalTrust
}

/// Computes SHA-256 hex digest of a `.zip` package file OR a deterministic
/// canonical hash of all non-ignored files inside an extension directory.
pub fn compute_package_sha256(path: &Path) -> Result<String> {
    if path.is_file() {
        let bytes = fs::read(path)
            .with_context(|| format!("读取文件 {} 失败", path.display()))?;
        let digest = Sha256::digest(&bytes);
        return Ok(hex_lower(&digest));
    }
    if !path.is_dir() {
        bail!("路径不存在：{}", path.display());
    }
    let mut rel_files = Vec::new();
    collect_files(path, path, &mut rel_files)?;
    rel_files.sort();

    let mut hasher = Sha256::new();
    for rel in rel_files {
        let full = path.join(&rel);
        let data = fs::read(&full)?;
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update((data.len() as u64).to_le_bytes());
        hasher.update(&data);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir)?.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        if name == ".git" || name == "target" || name == "node_modules" || name == "__pycache__" {
            continue;
        }
        if p.is_dir() {
            collect_files(root, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::{
        CertifiedSignature, IndexEntry, SourceVisibility, TrustBadge, TrustRecord,
        generate_keypair_b64, resolve_index_badge, sign_certified, verify_certified,
    };

    #[test]
    fn ed25519_certification_binds_id_version_and_sha256() {
        let (priv_b64, pub_b64) = generate_keypair_b64().expect("keygen");
        let sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let sig = sign_certified(&priv_b64, "dev.winova.hello", "1.0.0", sha).expect("sign");

        assert!(verify_certified(&pub_b64, "dev.winova.hello", "1.0.0", sha, &sig));
        // Upgrading version MUST invalidate certification!
        assert!(!verify_certified(&pub_b64, "dev.winova.hello", "1.0.1", sha, &sig));
        // Modifying sha256 MUST invalidate certification!
        assert!(!verify_certified(&pub_b64, "dev.winova.hello", "1.0.0", "deadbeef", &sig));
        // Different id MUST invalidate certification!
        assert!(!verify_certified(&pub_b64, "com.evil.spoof", "1.0.0", sha, &sig));

        let entry = IndexEntry {
            id: "dev.winova.hello".to_owned(),
            version: "1.0.0".to_owned(),
            abi: 1,
            min_shell: "0.1.9".to_owned(),
            download: String::new(),
            sha256: sha.to_owned(),
            repo: String::new(),
            commit: String::new(),
            permissions: vec![],
            source_visibility: SourceVisibility::MaintainerOnly,
            paid: true,
            pricing_note: "PRO".to_owned(),
            trust: TrustRecord {
                scanned: Some("2026-12-30".to_owned()),
                reviewed: None,
                certified: Some(CertifiedSignature {
                    signature: sig,
                    signed_at: "2026-12-30".to_owned(),
                }),
            },
        };
        assert_eq!(resolve_index_badge(&entry, Some(&pub_b64)), TrustBadge::Certified);
        assert!(TrustBadge::Certified.allow_green_shield());
        assert!(!TrustBadge::Reviewed.allow_green_shield());
        assert!(!TrustBadge::Scanned.allow_green_shield());
        assert_eq!(
            entry.source_visibility.disclosure_zh(),
            Some("闭源 · 源码仅限维护者审阅")
        );
    }
}
