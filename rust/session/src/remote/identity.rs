use std::{
    fs::File,
    io::{self, BufReader, Read},
    net::{IpAddr, Ipv4Addr},
    path::Path,
    sync::Arc,
};

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SanType,
};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::ptr;
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::{
        Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW},
        SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW},
    },
};

use super::config::Listener;

const IDENTITY_LIMIT: u64 = 16_384;

pub struct Device {
    pub id: String,
    pub name: String,
}

impl Device {
    pub fn from_settings_path(path: &Path) -> Self {
        let name = computer_name().unwrap_or_else(|| "Koba PC".into());
        let machine = machine_guid().unwrap_or_else(|| name.clone());
        let directory = path.to_string_lossy();
        let directory = directory
            .strip_prefix(r"\\?\")
            .unwrap_or(&directory)
            .replace('\\', "/");
        let mut digest = Sha256::new();
        digest.update(machine.as_bytes());
        digest.update([0]);
        digest.update(directory.as_bytes());
        Self {
            id: format!("{:x}", digest.finalize()),
            name,
        }
    }
}

pub struct TlsIdentity {
    pub config: Arc<ServerConfig>,
    pub fingerprint: String,
    pub authority_pem: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct PemPair {
    certificate: String,
    key: String,
}

pub fn home_assistant(settings: &Listener, directory: &Path) -> io::Result<TlsIdentity> {
    let legacy = || -> io::Result<TlsIdentity> {
        if settings.certificate.is_empty() || settings.private_key.is_empty() {
            return Err(io::Error::other("no legacy TLS identity"));
        }
        let certificate = load_text(Path::new(&settings.certificate))?;
        let key = load_text(Path::new(&settings.private_key))?;
        install_identity(PemPair { certificate, key }, None)
    };
    if let Ok(identity) = legacy() {
        return Ok(identity);
    }
    let path = directory.join("home-assistant-identity.json");
    let identity = load_or_create(&path, "Koba PC Manager", false)?;
    install_identity(identity, None)
}

pub fn mcp(directory: &Path, addresses: &[Ipv4Addr]) -> io::Result<TlsIdentity> {
    if addresses.is_empty() {
        return Err(io::Error::other("no local network addresses"));
    }
    let authority = load_or_create(
        &directory.join("mcp-lan-authority.json"),
        "Koba PC Manager MCP",
        true,
    )?;
    let authority_key = KeyPair::from_pem(&authority.key).map_err(io::Error::other)?;
    let issuer = Issuer::from_ca_cert_pem(&authority.certificate, authority_key)
        .map_err(io::Error::other)?;
    let key = KeyPair::generate().map_err(io::Error::other)?;
    let mut params = parameters("Koba PC Manager MCP Server", false);
    params.subject_alt_names = addresses
        .iter()
        .copied()
        .chain([Ipv4Addr::LOCALHOST])
        .map(|address| SanType::IpAddress(IpAddr::V4(address)))
        .collect();
    let leaf = params.signed_by(&key, &issuer).map_err(io::Error::other)?;
    let pair = PemPair {
        certificate: leaf.pem(),
        key: key.serialize_pem(),
    };
    install_identity(pair, Some(authority.certificate))
}

fn load_or_create(path: &Path, name: &str, authority: bool) -> io::Result<PemPair> {
    match load_text(path) {
        Ok(text) => return serde_json::from_str(&text).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let key = KeyPair::generate().map_err(io::Error::other)?;
    let cert = parameters(name, authority)
        .self_signed(&key)
        .map_err(io::Error::other)?;
    let identity = PemPair {
        certificate: cert.pem(),
        key: key.serialize_pem(),
    };
    let data = serde_json::to_vec(&identity).map_err(io::Error::other)?;
    crate::store::write_document(path, &data)?;
    Ok(identity)
}

fn parameters(name: &str, authority: bool) -> CertificateParams {
    let mut params = CertificateParams::default();
    let mut subject = DistinguishedName::new();
    subject.push(DnType::CommonName, name);
    params.distinguished_name = subject;
    if authority {
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    } else {
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    }
    params
}

fn install_identity(pair: PemPair, authority_pem: Option<String>) -> io::Result<TlsIdentity> {
    let mut chain: Vec<CertificateDer<'static>> =
        rustls_pemfile::certs(&mut pair.certificate.as_bytes()).collect::<Result<_, _>>()?;
    let first = chain
        .first()
        .ok_or_else(|| io::Error::other("missing server certificate"))?;
    let fingerprint = format!("{:x}", Sha256::digest(first.as_ref()));
    if let Some(authority) = &authority_pem {
        let authority =
            rustls_pemfile::certs(&mut authority.as_bytes()).collect::<Result<Vec<_>, _>>()?;
        chain.extend(authority);
    }
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut pair.key.as_bytes())?
        .ok_or_else(|| io::Error::other("missing server key"))?;
    let provider = rustls::crypto::ring::default_provider();
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(io::Error::other)?;
    Ok(TlsIdentity {
        config: Arc::new(config),
        fingerprint,
        authority_pem,
    })
}

fn load_text(path: &Path) -> io::Result<String> {
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("TLS identity is not a regular file"));
    }
    let mut text = String::new();
    BufReader::new(File::open(path)?)
        .take(IDENTITY_LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > IDENTITY_LIMIT {
        return Err(io::Error::other("TLS identity exceeds size limit"));
    }
    Ok(text)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn computer_name() -> Option<String> {
    let mut units = [0_u16; 256];
    let mut size = units.len() as u32;
    // This is the Windows host name instance shared with the legacy integration.
    if unsafe { GetComputerNameExW(ComputerNameDnsHostname, units.as_mut_ptr(), &mut size) } == 0 {
        return None;
    }
    let label = String::from_utf16_lossy(units.get(..size as usize)?);
    let label = label.trim().chars().take(128).collect::<String>();
    (!label.is_empty()).then_some(label)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn machine_guid() -> Option<String> {
    let key: Vec<_> = r"SOFTWARE\Microsoft\Cryptography"
        .encode_utf16()
        .chain([0])
        .collect();
    let name: Vec<_> = "MachineGuid".encode_utf16().chain([0]).collect();
    let mut value = [0_u16; 128];
    let mut size = std::mem::size_of_val(&value) as u32;
    // Match the source used by the legacy app. The raw machine identifier never leaves this process.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let length = value.iter().position(|unit| *unit == 0)?;
    if result != ERROR_SUCCESS || length == 0 {
        return None;
    }
    String::from_utf16(&value[..length]).ok()
}

#[cfg(target_os = "linux")]
fn computer_name() -> Option<String> {
    load_text(Path::new("/proc/sys/kernel/hostname"))
        .ok()
        .map(|name| name.trim().chars().take(128).collect())
        .filter(|name: &String| !name.is_empty())
}

#[cfg(target_os = "linux")]
fn machine_guid() -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .into_iter()
        .find_map(|file| {
            load_text(Path::new(file)).ok().and_then(|id| {
                let id = id.trim();
                (id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    .then(|| id.to_owned())
            })
        })
}
