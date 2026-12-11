//! The per-capture CA that signs one leaf per intercepted host. Both private keys live
//! only in memory and are dropped on retirement; only the CA certificate leaves this module.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rand::{TryRngCore as _, rngs::OsRng};
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    NameConstraints, PKCS_ECDSA_P256_SHA256, PublicKeyData as _, SerialNumber,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::{CertifiedKey, SigningKey};
use sha2::Sha256;
use time::OffsetDateTime;

/// The per-capture CA and the one leaf key every minted leaf shares; both live only here.
pub(crate) struct Authority {
    ca_pem: String,
    spki_pin: String,
    hosts: Vec<String>,
    keys: Mutex<Option<Keys>>,
}

// Private: the CA issuer, the leaf key (rcgen and rustls forms), the window, and the cache.
struct Keys {
    issuer: Issuer<'static, KeyPair>,
    leaf_key: KeyPair,
    signer: Arc<dyn SigningKey>,
    not_before: OffsetDateTime,
    not_after: OffsetDateTime,
    leaves: HashMap<String, Arc<CertifiedKey>>,
}

impl Authority {
    /// Generates the P-256 CA (CA:TRUE pathlen 0, keyCertSign only, critical NameConstraints
    /// permitting each of `hosts` as dNSName and excluding 0.0.0.0/0 and ::/0, valid from
    /// `now` - 1 h for exactly 24 h) and the shared P-256 leaf key. `hosts` are already normalised.
    /// An empty `hosts` is refused: without permitted subtrees the CA would be unconstrained.
    pub(crate) fn new(hosts: &[String], now: OffsetDateTime) -> Result<Authority, String> {
        if hosts.is_empty() {
            return Err("could not create the capture CA: no host to intercept".into());
        }
        let failed = |e: rcgen::Error| format!("could not create the capture CA: {e}");
        // Start an hour back so a client clock running slightly behind still accepts the chain.
        let not_before =
            now.replace_nanosecond(0).map_err(|e| e.to_string())? - time::Duration::HOUR;
        let not_after = not_before + time::Duration::DAY;

        let mut params = CertificateParams::default();
        params.distinguished_name = DistinguishedName::new();
        params
            .distinguished_name
            .push(DnType::CommonName, "Apinata capture CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        params.not_before = not_before;
        params.not_after = not_after;
        params.serial_number = Some(random_serial()?);
        // The CA can only vouch for the listed DNS names, never for any IP address.
        params.name_constraints = Some(NameConstraints {
            permitted_subtrees: hosts
                .iter()
                .map(|h| GeneralSubtree::DnsName(h.clone()))
                .collect(),
            excluded_subtrees: vec![
                GeneralSubtree::IpAddress(CidrSubnet::V4([0; 4], [0; 4])),
                GeneralSubtree::IpAddress(CidrSubnet::V6([0; 16], [0; 16])),
            ],
        });

        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(failed)?;
        let ca_pem = params.self_signed(&ca_key).map_err(failed)?.pem();
        let issuer = Issuer::new(params, ca_key);

        let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(failed)?;
        let digest = <Sha256 as sha2::Digest>::digest(leaf_key.subject_public_key_info());
        let spki_pin = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, digest);
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let signer = provider
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(
                leaf_key.serialized_der().to_vec().into(),
            ))
            .map_err(|e| format!("could not load the capture leaf key: {e}"))?;

        Ok(Authority {
            ca_pem,
            spki_pin,
            hosts: hosts.to_vec(),
            keys: Mutex::new(Some(Keys {
                issuer,
                leaf_key,
                signer,
                not_before,
                not_after,
                leaves: HashMap::new(),
            })),
        })
    }

    pub(crate) fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    /// Base64 (standard, padded) SHA-256 of the leaf key's SubjectPublicKeyInfo DER.
    pub(crate) fn spki_pin(&self) -> &str {
        &self.spki_pin
    }

    /// The cached leaf for `host` (ASCII case-insensitive), minted on first use: sole DNS SAN
    /// `host`, serverAuth, CA:FALSE, the CA's validity, a random serial. `Err` for a host not
    /// in `hosts`, once retired, or when minting fails, so the cache never outgrows the list.
    pub(crate) fn leaf(&self, host: &str) -> Result<Arc<CertifiedKey>, String> {
        let host = host.to_ascii_lowercase();
        if !self.hosts.contains(&host) {
            return Err(format!("{host} is not an intercepted host"));
        }
        let mut guard = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        let keys = guard.as_mut().ok_or("the capture CA has been retired")?;
        if let Some(leaf) = keys.leaves.get(&host) {
            return Ok(Arc::clone(leaf));
        }
        let der = mint(keys, &host)?;
        let leaf = Arc::new(CertifiedKey::new(vec![der], Arc::clone(&keys.signer)));
        keys.leaves.insert(host, Arc::clone(&leaf));
        Ok(leaf)
    }

    /// Drops both private keys and every cached leaf; `leaf` fails from then on.
    pub(crate) fn retire(&self) {
        *self.keys.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[cfg(test)]
    pub(crate) fn is_retired(&self) -> bool {
        self.keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
    }
}

// Signs a one-name server leaf over the shared leaf key. Every leaf shares that key, so each
// gets its own random serial; otherwise rcgen derives the same serial for all of them.
fn mint(keys: &Keys, host: &str) -> Result<CertificateDer<'static>, String> {
    let failed = |e: rcgen::Error| format!("could not mint a leaf for {host}: {e}");
    let mut params = CertificateParams::new(vec![host.to_owned()]).map_err(failed)?;
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, host);
    params.is_ca = IsCa::ExplicitNoCa;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.not_before = keys.not_before;
    params.not_after = keys.not_after;
    params.serial_number = Some(random_serial()?);
    let cert = params
        .signed_by(&keys.leaf_key, &keys.issuer)
        .map_err(failed)?;
    Ok(cert.der().clone())
}

// 16 random bytes with the top bit clear, so the DER integer stays positive.
fn random_serial() -> Result<SerialNumber, String> {
    let mut bytes = [0u8; 16];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| format!("no randomness for a certificate serial: {e}"))?;
    bytes[0] &= 0x7f;
    Ok(SerialNumber::from_slice(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use rustls::RootCertStore;
    use rustls::client::WebPkiServerVerifier;
    use rustls::client::danger::ServerCertVerifier as _;
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use sha2::{Digest as _, Sha256};
    use x509_parser::extensions::GeneralName;
    use x509_parser::prelude::{FromDer as _, X509Certificate};

    fn hosts() -> Vec<String> {
        vec!["a.test".into(), "b.test".into()]
    }

    fn ca_der(a: &Authority) -> Vec<u8> {
        let (_, pem) =
            x509_parser::pem::parse_x509_pem(a.ca_pem().as_bytes()).expect("one PEM block");
        assert_eq!(pem.label, "CERTIFICATE", "a certificate block");
        pem.contents
    }

    #[test]
    fn the_ca_is_a_name_constrained_pathlen_zero_signer_for_24_hours() {
        let now = time::OffsetDateTime::now_utc();
        let a = Authority::new(&hosts(), now).unwrap();
        let der = ca_der(&a);
        let (_, ca) = X509Certificate::from_der(&der).unwrap();
        let bc = ca
            .basic_constraints()
            .unwrap()
            .expect("basic constraints")
            .value;
        assert!(bc.ca, "CA:TRUE");
        assert_eq!(bc.path_len_constraint, Some(0), "pathlen 0");
        let ku = ca.key_usage().unwrap().expect("key usage").value;
        assert!(ku.key_cert_sign(), "keyCertSign");
        assert!(!ku.digital_signature() && !ku.crl_sign(), "nothing else");
        let nc = ca.name_constraints().unwrap().expect("name constraints");
        assert!(nc.critical, "critical");
        let permitted: Vec<String> = nc
            .value
            .permitted_subtrees
            .as_ref()
            .expect("permitted")
            .iter()
            .map(|s| match &s.base {
                GeneralName::DNSName(n) => n.to_string(),
                other => panic!("permitted {other:?}"),
            })
            .collect();
        assert_eq!(
            permitted,
            ["a.test", "b.test"],
            "one dNSName per listed host"
        );
        let excluded: Vec<Vec<u8>> = nc
            .value
            .excluded_subtrees
            .as_ref()
            .expect("excluded")
            .iter()
            .map(|s| match &s.base {
                GeneralName::IPAddress(b) => b.to_vec(),
                other => panic!("excluded {other:?}"),
            })
            .collect();
        assert_eq!(
            excluded,
            [vec![0u8; 8], vec![0u8; 32]],
            "0.0.0.0/0 and ::/0"
        );
        let from = ca.validity().not_before.timestamp();
        let to = ca.validity().not_after.timestamp();
        assert_eq!(to - from, 24 * 3600, "exactly 24 hours");
        assert!(
            (from - (now.unix_timestamp() - 3600)).abs() <= 1,
            "starts one hour back"
        );
        assert!(!a.ca_pem().contains("PRIVATE"), "the PEM carries no key");
    }

    #[test]
    fn a_leaf_names_only_its_host_and_carries_the_pinned_key() {
        let a = Authority::new(&hosts(), time::OffsetDateTime::now_utc()).unwrap();
        let leaf = a.leaf("a.test").unwrap();
        assert!(
            Arc::ptr_eq(&leaf, &a.leaf("A.TEST").unwrap()),
            "cached per host, any case"
        );
        assert_eq!(leaf.cert.len(), 1, "the leaf alone");
        let (_, x) = X509Certificate::from_der(leaf.cert[0].as_ref()).unwrap();
        let sans = &x
            .subject_alternative_name()
            .unwrap()
            .expect("SAN")
            .value
            .general_names;
        assert!(
            matches!(&sans[..], [GeneralName::DNSName("a.test")]),
            "{sans:?}"
        );
        assert!(
            x.extended_key_usage()
                .unwrap()
                .expect("EKU")
                .value
                .server_auth,
            "serverAuth"
        );
        let bc = x
            .basic_constraints()
            .unwrap()
            .expect("basic constraints")
            .value;
        assert!(!bc.ca, "CA:FALSE");
        let der = ca_der(&a);
        let (_, ca) = X509Certificate::from_der(&der).unwrap();
        assert_eq!(
            x.validity().not_before.timestamp(),
            ca.validity().not_before.timestamp(),
            "the CA's start"
        );
        assert_eq!(
            x.validity().not_after.timestamp(),
            ca.validity().not_after.timestamp(),
            "the CA's end"
        );
        assert_eq!(
            a.spki_pin(),
            STANDARD.encode(Sha256::digest(x.public_key().raw)),
            "the pin hashes the leaf SPKI"
        );
        assert!(a.leaf("c.test").is_err(), "an unlisted host gets no leaf");
    }

    #[test]
    fn two_leaves_have_distinct_serials() {
        let a = Authority::new(&hosts(), time::OffsetDateTime::now_utc()).unwrap();
        let (one, two) = (a.leaf("a.test").unwrap(), a.leaf("b.test").unwrap());
        let (_, x) = X509Certificate::from_der(one.cert[0].as_ref()).unwrap();
        let (_, y) = X509Certificate::from_der(two.cert[0].as_ref()).unwrap();
        assert_eq!(
            x.public_key().raw,
            y.public_key().raw,
            "one shared leaf key"
        );
        assert_ne!(x.raw_serial(), y.raw_serial(), "serials differ");
    }

    // webpki enforces the name constraints, so a leaf for an unlisted name fails under the CA.
    #[test]
    fn only_listed_names_verify_under_the_ca() {
        let a = Authority::new(&["a.test".into()], time::OffsetDateTime::now_utc()).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(ca_der(&a))).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .unwrap();
        let verify = |leaf: &CertificateDer<'_>, name: &str| {
            verifier.verify_server_cert(
                leaf,
                &[],
                &ServerName::try_from(name.to_owned()).unwrap(),
                &[],
                UnixTime::now(),
            )
        };
        let listed = a.leaf("a.test").unwrap();
        assert!(
            verify(&listed.cert[0], "a.test").is_ok(),
            "the listed host verifies"
        );
        let keys = a.keys.lock().unwrap();
        let unlisted = mint(keys.as_ref().unwrap(), "b.test").unwrap();
        assert!(
            verify(&unlisted, "b.test").is_err(),
            "outside the permitted subtree"
        );
    }

    // rcgen writes no permittedSubtrees for an empty list, which would leave the CA unconstrained.
    #[test]
    fn an_empty_host_list_is_refused() {
        let err = Authority::new(&[], time::OffsetDateTime::now_utc())
            .err()
            .expect("no CA without hosts");
        assert!(err.contains("no host"), "{err}");
    }

    #[test]
    fn retiring_drops_the_keys_and_stops_minting() {
        let a = Authority::new(&hosts(), time::OffsetDateTime::now_utc()).unwrap();
        a.leaf("a.test").unwrap();
        assert!(!a.is_retired(), "live before retire");
        a.retire();
        assert!(a.is_retired(), "retired");
        assert!(a.leaf("a.test").is_err(), "even a cached host");
        assert!(
            a.ca_pem().starts_with("-----BEGIN CERTIFICATE-----"),
            "the public PEM stays"
        );
    }

    #[test]
    #[ignore = "measurement; run in release through heavy"]
    fn leaf_mint_cost() {
        let hosts: Vec<String> = (0..200).map(|i| format!("h{i}.test")).collect();
        let a = Authority::new(&hosts, time::OffsetDateTime::now_utc()).unwrap();
        let time = |host: &str| {
            let t = std::time::Instant::now();
            a.leaf(host).unwrap();
            t.elapsed()
        };
        let mut first: Vec<std::time::Duration> = hosts.iter().map(|h| time(h)).collect();
        let mut cached: Vec<std::time::Duration> = hosts.iter().map(|h| time(h)).collect();
        first.sort();
        cached.sort();
        let at = |v: &[std::time::Duration], p: usize| v[(v.len() * p / 100).min(v.len() - 1)];
        println!(
            "first mint p50 {:?} p99 {:?}; cached p50 {:?} p99 {:?}",
            at(&first, 50),
            at(&first, 99),
            at(&cached, 50),
            at(&cached, 99)
        );
    }
}
