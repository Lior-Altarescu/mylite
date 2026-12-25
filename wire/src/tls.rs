use super::*;
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::sync::Arc;

#[derive(Clone)]
pub struct Config {
    server: Arc<ServerConfig>,
    required: bool,
}

pub fn load(options: &Value) -> io::Result<Option<Config>> {
    if options.is_null() {
        return Ok(None);
    }
    let invalid = || io::Error::other("Invalid TLS certificate or private key");
    let cert = options["cert"].as_str().ok_or_else(invalid)?;
    let key = options["key"].as_str().ok_or_else(invalid)?;
    let chain = CertificateDer::pem_file_iter(cert)
        .map_err(|_| invalid())?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| invalid())?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(|_| invalid())?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|_| invalid())?;
    let builder = if let Some(ca) = options["ca"].as_str() {
        let mut roots = rustls::RootCertStore::empty();
        for cert in CertificateDer::pem_file_iter(ca).map_err(|_| invalid())? {
            roots
                .add(cert.map_err(|_| invalid())?)
                .map_err(|_| invalid())?;
        }
        let verifier =
            rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                .allow_unauthenticated()
                .build()
                .map_err(|_| invalid())?;
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };
    let server = builder
        .with_single_cert(chain, key)
        .map_err(|_| invalid())?;
    Ok(Some(Config {
        server: Arc::new(server),
        required: options["required"] == true,
    }))
}

pub trait Socket: Read + Write {}
impl<T: Read + Write> Socket for T {}

pub struct Login {
    pub stream: Box<dyn Socket>,
    pub packet: (u8, Vec<u8>),
    pub cipher: String,
    pub version: String,
    pub client_certificate: Option<mylite::PeerCertificate>,
}

// Read exactly the SSLRequest before handing the socket to rustls. A buffered
// reader here could consume the beginning of the client's TLS handshake.
pub fn negotiate(mut socket: impl Socket + 'static, tls: Option<Config>) -> io::Result<Login> {
    let (seq, body) = read_packet(&mut socket)?;
    let wants_tls = body.get(1).is_some_and(|byte| byte & 8 != 0);
    if !wants_tls {
        if tls.is_some_and(|config| config.required) {
            write_packet(&mut socket, seq.wrapping_add(1), &error("3159 HY000 Connections using insecure transport are prohibited while --require_secure_transport=ON."))?;
            return Err(io::Error::other("TLS required"));
        }
        return Ok(Login {
            stream: Box::new(socket),
            packet: (seq, body),
            cipher: String::new(),
            version: String::new(),
            client_certificate: None,
        });
    }
    let config = tls.ok_or_else(|| io::Error::other("TLS unavailable"))?;
    if body.len() != 32 || seq != 1 {
        return Err(io::Error::other("Invalid SSLRequest"));
    }
    let connection = ServerConnection::new(config.server).map_err(io::Error::other)?;
    let mut stream = StreamOwned::new(connection, socket);
    let packet = read_packet(&mut stream)?;
    if packet.0 != 2 {
        return Err(io::Error::other("Invalid TLS login sequence"));
    }
    let cipher = stream
        .conn
        .negotiated_cipher_suite()
        .ok_or_else(|| io::Error::other("Missing TLS session"))?
        .suite();
    let version = match stream.conn.protocol_version() {
        Some(rustls::ProtocolVersion::TLSv1_3) => "TLSv1.3",
        Some(rustls::ProtocolVersion::TLSv1_2) => "TLSv1.2",
        _ => return Err(io::Error::other("Unsupported TLS version")),
    };
    Ok(Login {
        client_certificate: stream
            .conn
            .peer_certificates()
            .and_then(|chain| chain.first())
            .map(peer_identity),
        stream: Box::new(stream),
        packet,
        version: version.into(),
        cipher: cipher_name(cipher),
    })
}

// rustls validates the certificate chain and proof of possession during the
// handshake. Only read the verified leaf for MySQL's additional account checks.
fn peer_identity(leaf: &CertificateDer<'_>) -> mylite::PeerCertificate {
    use x509_cert::der::Decode;
    let Ok(cert) = x509_cert::Certificate::from_der(leaf.as_ref()) else {
        // Unrecognized names cannot satisfy a SUBJECT or ISSUER constraint.
        return mylite::PeerCertificate::default();
    };
    mylite::PeerCertificate {
        subject: mysql_name(&cert.tbs_certificate.subject),
        issuer: mysql_name(&cert.tbs_certificate.issuer),
    }
}

// MySQL compares OpenSSL's slash-separated names in certificate order.
// Reject unsupported encodings and attributes instead of dropping them.
fn mysql_name(name: &x509_cert::name::Name) -> Option<String> {
    use x509_cert::der::{Tag, Tagged};
    let mut result = String::new();
    for rdn in &name.0 {
        if rdn.0.len() != 1 {
            return None;
        }
        let attr = rdn.0.iter().next()?;
        let key = match attr.oid.to_string().as_str() {
            "2.5.4.3" => "CN",
            "2.5.4.4" => "SN",
            "2.5.4.5" => "serialNumber",
            "2.5.4.6" => "C",
            "2.5.4.7" => "L",
            "2.5.4.8" => "ST",
            "2.5.4.9" => "street",
            "2.5.4.10" => "O",
            "2.5.4.11" => "OU",
            "2.5.4.12" => "title",
            "2.5.4.42" => "GN",
            "1.2.840.113549.1.9.1" => "emailAddress",
            "0.9.2342.19200300.100.1.25" => "DC",
            "0.9.2342.19200300.100.1.1" => "UID",
            _ => return None,
        };
        if !matches!(
            attr.value.tag(),
            Tag::PrintableString | Tag::Utf8String | Tag::Ia5String
        ) {
            return None;
        }
        let text = std::str::from_utf8(attr.value.value()).ok()?;
        if !text.bytes().all(|b| matches!(b, 32..=126) && b != b'\\') {
            return None;
        }
        result.push('/');
        result.push_str(key);
        result.push('=');
        for c in text.chars() {
            if matches!(c, '/' | '+') {
                result.push('\\')
            }
            result.push(c);
        }
    }
    Some(result)
}

fn cipher_name(cipher: rustls::CipherSuite) -> String {
    use rustls::CipherSuite::*;
    match cipher {
        TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 => "ECDHE-RSA-AES128-GCM-SHA256",
        TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384 => "ECDHE-RSA-AES256-GCM-SHA384",
        TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 => "ECDHE-ECDSA-AES128-GCM-SHA256",
        TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384 => "ECDHE-ECDSA-AES256-GCM-SHA384",
        TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256 => "ECDHE-RSA-CHACHA20-POLY1305",
        TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256 => "ECDHE-ECDSA-CHACHA20-POLY1305",
        _ => return format!("{cipher:?}").replace("TLS13_", "TLS_"),
    }
    .into()
}
