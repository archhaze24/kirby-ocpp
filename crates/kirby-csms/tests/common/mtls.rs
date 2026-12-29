//! A loopback listener and station trust the same temporary CA.
//! Only the public root goes to disk.

use kirby_csms_core::{CsmsConfig, SecurityProfile, server_config_with_client_ca};
use kirby_ocpp_core::config::{IdentityPem, TlsConfig};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
};
use tempfile::NamedTempFile;

pub(crate) struct MutualTls {
    root: NamedTempFile,
    client: IdentityPem,
}

impl MutualTls {
    pub(crate) fn configure(server: &mut CsmsConfig, station: &str, sign: bool) -> Self {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name = name("Loopback CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let pem = params.self_signed(&key).unwrap().pem();
        if sign {
            let ca = kirby_csms_core::SigningCa::from_pem(&pem, &key.serialize_pem()).unwrap();
            server.signing_ca = Some(std::sync::Arc::new(ca));
        }
        let root = NamedTempFile::new().unwrap();
        std::fs::write(root.path(), &pem).unwrap();
        let issuer = Issuer::new(params, key);
        let listener = identity(&issuer, "localhost", vec!["127.0.0.1".to_owned()]);
        server.security.profile = SecurityProfile::MutualTls;
        server.tls = Some(
            server_config_with_client_ca(
                listener.chain_pem.as_bytes(),
                listener.key_pem.as_bytes(),
                pem.as_bytes(),
            )
            .unwrap(),
        );
        Self {
            root,
            client: identity(&issuer, station, Vec::new()),
        }
    }

    pub(crate) fn root_pem(&self) -> String {
        std::fs::read_to_string(self.root.path()).unwrap()
    }

    pub(crate) fn station_tls(&self) -> TlsConfig {
        TlsConfig {
            ca_file: Some(self.root.path().to_owned()),
            identity_pem: Some(self.client.clone()),
            ..TlsConfig::default()
        }
    }
}

fn name(cn: &str) -> DistinguishedName {
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, cn);
    name
}

fn identity(issuer: &Issuer<'_, KeyPair>, cn: &str, names: Vec<String>) -> IdentityPem {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(names).unwrap();
    params.distinguished_name = name(cn);
    IdentityPem {
        chain_pem: params.signed_by(&key, issuer).unwrap().pem(),
        key_pem: key.serialize_pem(),
    }
}
