#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::OnceLock;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, SanType,
};
use rj_home_core::alexa::CertFetcher;
use rj_home_core::AppError;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::EncodePrivateKey;
use rsa::signature::{RandomizedSigner, SignatureEncoding};
use rsa::RsaPrivateKey;
use sha1::Sha1;
use sha2::Sha256;

pub const TEST_SKILL_ID: &str = "amzn1.ask.skill.e2e-test-1234";
pub const TEST_CERT_URL: &str = "https://s3.amazonaws.com/echo.api/echo-api-cert-test.pem";
pub const TEST_WRONG_SAN_CERT_URL: &str = "https://s3.amazonaws.com/echo.api/wrong-san.pem";

/// Cryptographic Alexa request signer backed by a real ephemeral RSA X.509 CA & leaf cert.
#[derive(Clone)]
pub struct TestAlexaPki {
    pub root_ca_der: Vec<u8>,
    pub valid_chain_pem: Vec<u8>,
    pub wrong_san_chain_pem: Vec<u8>,
    pub leaf_private_key: RsaPrivateKey,
    pub wrong_san_private_key: RsaPrivateKey,
}

impl TestAlexaPki {
    pub fn shared() -> Self {
        static PKI: OnceLock<TestAlexaPki> = OnceLock::new();
        PKI.get_or_init(Self::generate).clone()
    }

    pub fn generate() -> Self {
        let mut rng = rand::thread_rng();

        let ca_rsa = RsaPrivateKey::new(&mut rng, 2048).expect("generate CA RSA key");
        let ca_pkcs8 = ca_rsa.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let ca_kp = KeyPair::from_pem(&ca_pkcs8).expect("CA keypair");
        let mut ca_params = CertificateParams::new(Vec::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "RJ Test Root CA");
        let ca_cert = ca_params.self_signed(&ca_kp).expect("self-sign CA");

        let leaf_rsa = RsaPrivateKey::new(&mut rng, 2048).expect("generate leaf RSA key");
        let leaf_pkcs8 = leaf_rsa.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let leaf_kp = KeyPair::from_pem(&leaf_pkcs8).expect("leaf keypair");
        let mut leaf_params = CertificateParams::new(Vec::new()).unwrap();
        leaf_params.subject_alt_names =
            vec![SanType::DnsName("echo-api.amazon.com".try_into().unwrap())];
        leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        leaf_params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyEncipherment,
        ];
        let leaf_cert = leaf_params
            .signed_by(&leaf_kp, &ca_cert, &ca_kp)
            .expect("sign leaf cert");
        let valid_chain_pem = format!("{}\n{}", leaf_cert.pem(), ca_cert.pem()).into_bytes();

        let bad_rsa = RsaPrivateKey::new(&mut rng, 2048).expect("generate bad RSA key");
        let bad_pkcs8 = bad_rsa.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let bad_kp = KeyPair::from_pem(&bad_pkcs8).expect("bad keypair");
        let mut bad_params = CertificateParams::new(Vec::new()).unwrap();
        bad_params.subject_alt_names =
            vec![SanType::DnsName("evil.example.com".try_into().unwrap())];
        bad_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let bad_cert = bad_params
            .signed_by(&bad_kp, &ca_cert, &ca_kp)
            .expect("sign bad cert");
        let wrong_san_chain_pem = format!("{}\n{}", bad_cert.pem(), ca_cert.pem()).into_bytes();

        Self {
            root_ca_der: ca_cert.der().to_vec(),
            valid_chain_pem,
            wrong_san_chain_pem,
            leaf_private_key: leaf_rsa,
            wrong_san_private_key: bad_rsa,
        }
    }

    pub fn sign_sha256(&self, body: &[u8]) -> String {
        let mut rng = rand::thread_rng();
        let key = SigningKey::<Sha256>::new(self.leaf_private_key.clone());
        let sig = key.sign_with_rng(&mut rng, body);
        STANDARD.encode(sig.to_bytes())
    }

    pub fn sign_sha1(&self, body: &[u8]) -> String {
        let mut rng = rand::thread_rng();
        let key = SigningKey::<Sha1>::new(self.leaf_private_key.clone());
        let sig = key.sign_with_rng(&mut rng, body);
        STANDARD.encode(sig.to_bytes())
    }

    pub fn sign_wrong_san_sha256(&self, body: &[u8]) -> String {
        let mut rng = rand::thread_rng();
        let key = SigningKey::<Sha256>::new(self.wrong_san_private_key.clone());
        let sig = key.sign_with_rng(&mut rng, body);
        STANDARD.encode(sig.to_bytes())
    }
}

pub struct MemoryCertFetcher {
    certs: HashMap<String, Vec<u8>>,
}

impl MemoryCertFetcher {
    pub fn from_pki(pki: &TestAlexaPki) -> Self {
        let mut certs = HashMap::new();
        certs.insert(TEST_CERT_URL.to_string(), pki.valid_chain_pem.clone());
        certs.insert(
            TEST_WRONG_SAN_CERT_URL.to_string(),
            pki.wrong_san_chain_pem.clone(),
        );
        Self { certs }
    }
}

#[async_trait]
impl CertFetcher for MemoryCertFetcher {
    async fn fetch_pem(&self, url: &str) -> Result<Vec<u8>, AppError> {
        self.certs
            .get(url)
            .cloned()
            .ok_or_else(|| AppError::unauthorized(format!("unknown test cert url: {url}")))
    }
}
