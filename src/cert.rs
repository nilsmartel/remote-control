use std::fs;
use std::io::{self, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use rcgen::{
    CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose, SanType,
};
use time::{Duration, OffsetDateTime};

use crate::Error;

/// Apple rejects TLS server certificates valid for more than 825 days.
const VALIDITY: Duration = Duration::days(800);
/// Regenerate this long before the certificate expires.
const RENEW_BEFORE: Duration = Duration::days(30);

/// The folder where certificates are saved, named after `app_name`.
pub(crate) fn storage(app_name: &str) -> Result<PathBuf, Error> {
    directories::ProjectDirs::from("", "", app_name)
        .map(|dirs| dirs.config_dir().to_owned())
        .ok_or_else(|| Error::Storage {
            path: PathBuf::from(app_name),
            source: io::Error::new(io::ErrorKind::NotFound, "no home directory found"),
        })
}

/// Loads the certificate for `ip` from `storage`, or generates and saves a
/// new one if it is missing or expires soon. Returns `(cert, key)` as PEM.
pub(crate) fn load_or_generate(storage: &Path, ip: IpAddr) -> Result<(String, String), Error> {
    let dir = storage.join("certs").join(ip.to_string().replace(':', "_"));
    if let Some(pem) = load(&dir) {
        return Ok(pem);
    }

    let (cert, key, expires) = generate(ip).map_err(|e| Error::Certificate(e.to_string()))?;
    let storage_error = |path: PathBuf| move |source| Error::Storage { path, source };
    fs::create_dir_all(&dir).map_err(storage_error(dir.clone()))?;
    let path = dir.join("key.pem");
    write_private(&path, &key).map_err(storage_error(path))?;
    let path = dir.join("cert.pem");
    fs::write(&path, &cert).map_err(storage_error(path))?;
    // Written last, so an interrupted save is regenerated next time.
    let path = dir.join("expires");
    fs::write(&path, expires.unix_timestamp().to_string()).map_err(storage_error(path))?;
    Ok((cert, key))
}

fn load(dir: &Path) -> Option<(String, String)> {
    let expires: i64 = fs::read_to_string(dir.join("expires"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let expires = OffsetDateTime::from_unix_timestamp(expires).ok()?;
    if expires - OffsetDateTime::now_utc() < RENEW_BEFORE {
        return None;
    }
    let cert = fs::read_to_string(dir.join("cert.pem")).ok()?;
    let key = fs::read_to_string(dir.join("key.pem")).ok()?;
    Some((cert, key))
}

fn generate(ip: IpAddr) -> Result<(String, String, OffsetDateTime), rcgen::Error> {
    let now = OffsetDateTime::now_utc();
    let mut p = CertificateParams::default();
    p.distinguished_name
        .push(DnType::CommonName, "remote-control");
    p.subject_alt_names = vec![SanType::IpAddress(ip)];
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.not_before = now - Duration::days(1);
    p.not_after = now + VALIDITY;
    let key = KeyPair::generate()?;
    let cert = p.self_signed(&key)?;
    Ok((cert.pem(), key.serialize_pem(), p.not_after))
}

/// Writes a file only the current user can read.
fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let mut file = options.open(path)?;
        // `mode` only applies to new files.
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(contents.as_bytes())
    }
    #[cfg(not(unix))]
    {
        options.open(path)?.write_all(contents.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_and_renews() {
        let dir = tempfile::tempdir().unwrap();
        let ip: IpAddr = "192.168.1.20".parse().unwrap();
        let (first, _) = load_or_generate(dir.path(), ip).unwrap();
        let (again, _) = load_or_generate(dir.path(), ip).unwrap();
        assert_eq!(first, again);

        let other = load_or_generate(dir.path(), "10.0.0.2".parse().unwrap()).unwrap();
        assert_ne!(first, other.0);

        let soon = OffsetDateTime::now_utc() + Duration::days(10);
        let expires = dir.path().join("certs/192.168.1.20/expires");
        fs::write(expires, soon.unix_timestamp().to_string()).unwrap();
        let (renewed, _) = load_or_generate(dir.path(), ip).unwrap();
        assert_ne!(first, renewed);
    }

    #[test]
    fn ipv6_folder_names() {
        let dir = tempfile::tempdir().unwrap();
        load_or_generate(dir.path(), "fe80::1".parse().unwrap()).unwrap();
        assert!(dir.path().join("certs/fe80__1/cert.pem").exists());
    }

    #[cfg(unix)]
    #[test]
    fn key_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        load_or_generate(dir.path(), "127.0.0.1".parse().unwrap()).unwrap();
        let mode = fs::metadata(dir.path().join("certs/127.0.0.1/key.pem"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
