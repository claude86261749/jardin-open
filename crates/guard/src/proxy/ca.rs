//! The guard's certificate authority: the only one a code session's sandbox trusts, so the
//! guard can read agy's HTTPS requests.
//!
//! It is made once and reused by every session (`ca-cert.pem`, 0644, the one the sandbox
//! trusts; `ca-key.pem`, 0600; their folder 0700), under a lock so two sessions starting at once
//! don't make two. A pair that doesn't belong together (or can't be read) is replaced, since
//! nothing could be signed with it anyway. The leaf certificates it signs, one per host a
//! session connects to, live only in memory.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose,
};
use rustls::ServerConfig;
use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::CryptoProvider;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use time::{Duration, OffsetDateTime};

pub const CERT_FILE: &str = "ca-cert.pem";
pub const KEY_FILE: &str = "ca-key.pem";
const LOCK_FILE: &str = ".lock";
const NAME: &str = "jardin guard CA (code sessions)";
// Leaves are made per host the agent connects to; past this many the cache starts again.
const MAX_LEAVES: usize = 1024;

pub(crate) struct Ca {
    issuer: Issuer<'static, KeyPair>,
    cert_path: PathBuf,
    provider: Arc<CryptoProvider>,
    leaves: Mutex<HashMap<String, Arc<ServerConfig>>>,
}

impl Ca {
    /// The CA in `dir`, made if there's none (blocking: file locks and key generation).
    pub(crate) fn load_or_create(dir: &Path, provider: Arc<CryptoProvider>) -> anyhow::Result<Ca> {
        fs::create_dir_all(dir).with_context(|| format!("{}", dir.display()))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(dir.join(LOCK_FILE))?;
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)?;
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);
        let issuer = match load(&cert_path, &key_path, &provider) {
            Ok(issuer) => issuer,
            Err(e) => {
                if cert_path.exists() || key_path.exists() {
                    tracing::warn!(dir = %dir.display(), error = %format!("{e:#}"), "guard: replacing its CA");
                }
                create(dir, &cert_path, &key_path)?;
                load(&cert_path, &key_path, &provider).context("the CA just made")?
            }
        };
        drop(lock);
        Ok(Ca {
            issuer,
            cert_path,
            provider,
            leaves: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn cert_path(&self) -> &Path {
        &self.cert_path
    }

    /// TLS for one host (a name or an IP address): a leaf for it alone, HTTP/1.1 only.
    pub(crate) fn server_config(&self, host: &str) -> anyhow::Result<Arc<ServerConfig>> {
        let mut leaves = self.leaves.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = leaves.get(host) {
            return Ok(c.clone());
        }
        let (cert, key) = leaf(&self.issuer, host)?;
        let mut cfg = ServerConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)?;
        // agy and the tools speak HTTP/1.1 to the guard; offering only that keeps one parser.
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let cfg = Arc::new(cfg);
        if leaves.len() >= MAX_LEAVES {
            leaves.clear();
        }
        leaves.insert(host.to_string(), cfg.clone());
        Ok(cfg)
    }
}

fn load(
    cert_path: &Path,
    key_path: &Path,
    provider: &Arc<CryptoProvider>,
) -> anyhow::Result<Issuer<'static, KeyPair>> {
    let meta = fs::metadata(key_path).context("no key")?;
    if meta.permissions().mode() & 0o077 != 0 {
        // Readable by others: whoever read it can sign for any host. Not ours to trust.
        bail!(
            "the key was readable by others ({:o})",
            meta.permissions().mode() & 0o777
        );
    }
    let key = KeyPair::from_pem(&fs::read_to_string(key_path)?).context("the key")?;
    let pem = fs::read_to_string(cert_path).context("no certificate")?;
    let issuer = Issuer::from_ca_cert_pem(&pem, key).context("the certificate")?;
    self_check(&issuer, &pem, provider)?;
    Ok(issuer)
}

/// Signs a leaf and checks it the way a client would, against the certificate on disk: so the
/// key and the certificate belong together and the leaves are ones clients accept.
fn self_check(
    issuer: &Issuer<'static, KeyPair>,
    pem: &str,
    provider: &Arc<CryptoProvider>,
) -> anyhow::Result<()> {
    let ca = rustls_pki_types::pem::PemObject::from_pem_slice(pem.as_bytes())
        .context("the certificate")?;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca)?;
    let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        provider.clone(),
    )
    .build()?;
    let name = "self-check.guard.invalid";
    let (leaf, _) = leaf(issuer, name)?;
    verifier
        .verify_server_cert(
            &leaf,
            &[],
            &ServerName::try_from(name)?,
            &[],
            UnixTime::now(),
        )
        .context("the key and the certificate don't belong together")?;
    Ok(())
}

fn create(dir: &Path, cert_path: &Path, key_path: &Path) -> anyhow::Result<()> {
    let now = OffsetDateTime::now_utc();
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, NAME);
    dn.push(DnType::OrganizationName, "jardin");
    p.distinguished_name = dn;
    // It signs leaves only, never another CA.
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    p.not_before = now - Duration::days(1);
    p.not_after = now + Duration::days(3650);
    let key = KeyPair::generate()?;
    let cert = p.self_signed(&key)?;
    // Each file is written aside and moved into place, the key first: a reader never sees half
    // a file, and a certificate on disk always has its key.
    write_new(dir, key_path, key.serialize_pem().as_bytes(), 0o600)?;
    write_new(dir, cert_path, cert.pem().as_bytes(), 0o644)?;
    Ok(())
}

fn write_new(dir: &Path, path: &Path, data: &[u8], mode: u32) -> anyhow::Result<()> {
    let tmp = dir.join(format!(
        ".{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("ca")
    ));
    let _ = fs::remove_file(&tmp);
    let mut f: File = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(mode)
        .open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    // The mode given at creation is masked by the umask; this one isn't.
    fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn leaf(
    issuer: &Issuer<'static, KeyPair>,
    host: &str,
) -> anyhow::Result<(CertificateDer<'static>, PrivateKeyDer<'static>)> {
    let now = OffsetDateTime::now_utc();
    // A name or an IP address (rcgen makes the matching subjectAltName).
    let mut p = CertificateParams::new(vec![host.to_string()])?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, host);
    p.distinguished_name = dn;
    p.is_ca = IsCa::ExplicitNoCa;
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.use_authority_key_identifier_extension = true;
    p.not_before = now - Duration::days(1);
    p.not_after = now + Duration::days(365);
    let key = KeyPair::generate()?;
    let cert = p.signed_by(&key, issuer)?;
    Ok((
        cert.der().clone(),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    ))
}
