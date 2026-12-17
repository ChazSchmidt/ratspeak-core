//! Host-owned local trust, or explicitly supplied certificate files. No online
//! service is contacted. Renewal changes the certificate used by new handshakes.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use ratspeak_api::browser::{BrowserAccessSettings, BrowserCertificate, BrowserTransport};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, NameConstraints,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use time::{Duration, OffsetDateTime};
use zeroize::Zeroizing;

use crate::host::BROWSER_ACCESS_DIR;

const MAX_PEM_BYTES: u64 = 1 << 20;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug)]
struct CertificateResolver(RwLock<Arc<CertifiedKey>>);

impl ResolvesServerCert for CertificateResolver {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0.read().ok().map(|certificate| certificate.clone())
    }
}

#[derive(Clone)]
enum Source {
    Local { directory: PathBuf, host: String },
    Provided { certificate: PathBuf, key: PathBuf },
}

pub(super) struct Material {
    pub configuration: Arc<rustls::ServerConfig>,
    pub public_certificate: Option<String>,
    pub fingerprint: String,
    source: Source,
    host: String,
    resolver: Arc<CertificateResolver>,
    renew_at: OffsetDateTime,
    previous: [u8; 32],
}

impl Material {
    /// Only local files and cryptography. Run on a blocking worker.
    pub(super) fn load(root: &Path, settings: &BrowserAccessSettings) -> Result<Option<Self>> {
        if settings.transport != BrowserTransport::Https {
            return Ok(None);
        }
        let origin = ratspeak_runtime::browser_access::public_origin(settings)
            .map_err(|_| "The browser address is invalid")?;
        let url = url::Url::parse(&origin).map_err(|_| "The browser address is invalid")?;
        let host = url
            .host()
            .ok_or("The browser address has no host")?
            .to_string();
        let host = host.trim_matches(['[', ']']).to_owned();
        let source = match &settings.certificate {
            BrowserCertificate::Local => {
                let digest = hex::encode(rns_crypto::sha::sha256(host.as_bytes()));
                let directory = root.join(BROWSER_ACCESS_DIR).join("tls").join(format!(
                    "{digest}-{}",
                    settings.local_certificate_generation
                ));
                initialize_local(&directory, &host)?;
                Source::Local {
                    directory,
                    host: host.clone(),
                }
            }
            BrowserCertificate::Provided {
                certificate_path,
                private_key_path,
            } => Source::Provided {
                certificate: certificate_path.into(),
                key: private_key_path.into(),
            },
        };
        let (certified, public_certificate, fingerprint, renew_at, previous) =
            load_source(&source, &host)?;
        let resolver = Arc::new(CertificateResolver(RwLock::new(Arc::new(certified))));
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut configuration = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| "TLS protocol setup failed")?
            .with_no_client_auth()
            .with_cert_resolver(resolver.clone());
        configuration.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Some(Self {
            configuration: Arc::new(configuration),
            public_certificate,
            fingerprint,
            source,
            host,
            resolver,
            renew_at,
            previous,
        }))
    }

    /// Checks supplied files and renews local leaves before expiry. A broken
    /// supplied certificate fails closed rather than serving a mismatched key.
    pub(super) fn refresh(&mut self) -> Result<()> {
        if matches!(self.source, Source::Local { .. }) && OffsetDateTime::now_utc() < self.renew_at
        {
            return Ok(());
        }
        let (certified, public, fingerprint, renew_at, previous) =
            load_source(&self.source, &self.host)?;
        if previous != self.previous {
            *self
                .resolver
                .0
                .write()
                .map_err(|_| "TLS certificate state is unavailable")? = Arc::new(certified);
            self.previous = previous;
        }
        self.renew_at = renew_at;
        self.public_certificate = public;
        self.fingerprint = fingerprint;
        Ok(())
    }
}

type Loaded = (
    CertifiedKey,
    Option<String>,
    String,
    OffsetDateTime,
    [u8; 32],
);

fn load_source(source: &Source, host: &str) -> Result<Loaded> {
    let (chain_pem, key_pem, public, renew_at) = match source {
        Source::Local { directory, host } => {
            let ca_pem = read_pem(&directory.join("ca.pem"))?;
            let key_pem = Zeroizing::new(read_pem(&directory.join("ca-key.pem"))?);
            let ca_key =
                KeyPair::from_pem(&key_pem).map_err(|_| "The local HTTPS key could not be read")?;
            let issuer = Issuer::from_ca_cert_pem(&ca_pem, ca_key)
                .map_err(|_| "The local trust certificate could not be read")?;
            let root_der = CertificateDer::from_pem_slice(ca_pem.as_bytes())
                .map_err(|_| "The local trust certificate is invalid")?;
            let ca_expiry = expiry(&root_der)?;
            if ca_expiry <= OffsetDateTime::now_utc() + Duration::days(91) {
                return Err(
                    "The local trust certificate is near expiry; configure a new certificate and trust it on your devices",
                );
            }
            let mut params = CertificateParams::new(vec![host.clone()])
                .map_err(|_| "The certificate address is invalid")?;
            let now = OffsetDateTime::now_utc();
            params.not_before = now - Duration::days(1);
            params.not_after = now + Duration::days(90);
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            let key = KeyPair::generate().map_err(|_| "The HTTPS key could not be generated")?;
            let cert = params
                .signed_by(&key, &issuer)
                .map_err(|_| "The HTTPS certificate could not be generated")?;
            (
                format!("{}{}", cert.pem(), ca_pem),
                Zeroizing::new(key.serialize_pem()),
                Some(ca_pem),
                now + Duration::days(83),
            )
        }
        Source::Provided { certificate, key } => (
            read_pem(certificate)?,
            Zeroizing::new(read_pem(key)?),
            None,
            OffsetDateTime::now_utc() + Duration::hours(1),
        ),
    };
    let chain = CertificateDer::pem_slice_iter(chain_pem.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| "The HTTPS certificate chain is invalid")?;
    let first = chain.first().ok_or("The HTTPS certificate file is empty")?;
    if expiry(first)? <= OffsetDateTime::now_utc() {
        return Err("The HTTPS certificate has expired");
    }
    let parsed = rustls::server::ParsedCertificate::try_from(first)
        .map_err(|_| "The HTTPS certificate is invalid")?;
    let name =
        ServerName::try_from(host.to_owned()).map_err(|_| "The certificate address is invalid")?;
    rustls::client::verify_server_name(&parsed, &name)
        .map_err(|_| "The HTTPS certificate does not match the configured address")?;
    let fingerprint = match &public {
        Some(pem) => {
            let certificate = CertificateDer::from_pem_slice(pem.as_bytes())
                .map_err(|_| "The local trust certificate is invalid")?;
            hex::encode(rns_crypto::sha::sha256(certificate.as_ref()))
        }
        None => hex::encode(rns_crypto::sha::sha256(first.as_ref())),
    };
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|_| "The HTTPS private key is invalid")?;
    let provider = rustls::crypto::ring::default_provider();
    let certified = CertifiedKey::from_der(chain, key, &provider)
        .map_err(|_| "The HTTPS certificate and private key do not match")?;
    let mut digest = chain_pem.into_bytes();
    digest.extend_from_slice(key_pem.as_bytes());
    let previous = rns_crypto::sha::sha256(&digest);
    zeroize::Zeroize::zeroize(&mut digest);
    Ok((certified, public, fingerprint, renew_at, previous))
}

fn expiry(certificate: &CertificateDer<'_>) -> Result<OffsetDateTime> {
    let (_, parsed) = x509_parser::parse_x509_certificate(certificate.as_ref())
        .map_err(|_| "The HTTPS certificate is invalid")?;
    let now = OffsetDateTime::now_utc();
    let validity = parsed.validity();
    if validity.not_before.timestamp() > now.unix_timestamp() {
        return Err("The HTTPS certificate is not valid yet; check the host clock");
    }
    OffsetDateTime::from_unix_timestamp(validity.not_after.timestamp())
        .map_err(|_| "The HTTPS certificate expiry is invalid")
}

fn initialize_local(directory: &Path, host: &str) -> Result<()> {
    private_directory(directory)?;
    let cert_path = directory.join("ca.pem");
    let key_path = directory.join("ca-key.pem");
    if cert_path.exists() && key_path.exists() {
        return Ok(());
    }
    if cert_path.exists() || key_path.exists() {
        return Err(
            "Local HTTPS trust files are incomplete; restore them or use a supplied certificate",
        );
    }
    let mut params =
        CertificateParams::new(Vec::<String>::new()).map_err(|_| "Local HTTPS setup failed")?;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params
        .distinguished_name
        .push(DnType::CommonName, "Ratspeak local browser access");
    params.not_before = OffsetDateTime::now_utc() - Duration::days(1);
    params.not_after = OffsetDateTime::now_utc() + Duration::days(3650);
    let ip = host.parse::<IpAddr>().ok();
    let dns = if ip.is_none() {
        host.to_owned()
    } else {
        format!("{}.invalid", hex::encode(rns_crypto::random::random_16()))
    };
    let v4 = match ip {
        Some(IpAddr::V4(ip)) => format!("{ip}/32"),
        _ => "0.0.0.0/32".into(),
    };
    let v6 = match ip {
        Some(IpAddr::V6(ip)) => format!("{ip}/128"),
        _ => "::/128".into(),
    };
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![
            GeneralSubtree::DnsName(dns),
            GeneralSubtree::IpAddress(
                v4.parse()
                    .map_err(|_| "Local certificate address is invalid")?,
            ),
            GeneralSubtree::IpAddress(
                v6.parse()
                    .map_err(|_| "Local certificate address is invalid")?,
            ),
        ],
        excluded_subtrees: vec![],
    });
    let key = KeyPair::generate().map_err(|_| "The local trust key could not be generated")?;
    let cert = params
        .self_signed(&key)
        .map_err(|_| "The local trust certificate could not be generated")?;
    write_new(&key_path, Zeroizing::new(key.serialize_pem()).as_bytes())?;
    write_new(&cert_path, cert.pem().as_bytes())?;
    Ok(())
}

fn private_directory(directory: &Path) -> Result<()> {
    if let Some(parent) = directory.parent()
        && !parent.exists()
    {
        private_directory(parent)?;
    }
    match fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Err("The HTTPS storage path must be a private directory"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(directory)
            .map_err(|_| "The HTTPS storage directory could not be created")?,
        Err(_) => return Err("The HTTPS storage directory could not be read"),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
            .map_err(|_| "The HTTPS storage directory could not be secured")?;
    }
    Ok(())
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|_| "The local HTTPS trust files could not be created")?;
    file.write_all(data)
        .and_then(|_| file.sync_all())
        .map_err(|_| "The local HTTPS trust files could not be saved")
}

fn read_pem(path: &Path) -> Result<String> {
    let file =
        fs::File::open(path).map_err(|_| "An HTTPS certificate or key file could not be opened")?;
    if !file
        .metadata()
        .map_err(|_| "An HTTPS certificate or key file could not be read")?
        .is_file()
    {
        return Err("An HTTPS certificate or key path is not a regular file");
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_PEM_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "An HTTPS certificate or key file could not be read")?;
    if bytes.len() as u64 > MAX_PEM_BYTES {
        return Err("An HTTPS certificate or key file is too large");
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|_| "An HTTPS certificate or key file is not PEM text")
}

#[cfg(test)]
pub(super) fn test_chain(material: &Material) -> Vec<CertificateDer<'static>> {
    material.resolver.0.read().unwrap().cert.clone()
}
