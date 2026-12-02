//! `cargo xtask ca-bundle`: write the container image's CA file from the webpki root set.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// Every root in `webpki_root_certs::TLS_SERVER_ROOT_CERTS` as concatenated PEM blocks.
pub fn render() -> String {
    // OpenSSL-style blocks: base64 wrapped at 64 columns between the CERTIFICATE markers.
    let mut out = String::new();
    for cert in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        let body = STANDARD.encode(cert.as_ref());
        out.push_str("-----BEGIN CERTIFICATE-----\n");
        for line in body.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
            out.push('\n');
        }
        out.push_str("-----END CERTIFICATE-----\n");
    }
    out
}

/// Write [`render`]'s bundle to `out`.
pub fn run(out: &Path) -> anyhow::Result<ExitCode> {
    std::fs::write(out, render()).with_context(|| format!("writing {}", out.display()))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use rustls_pki_types::CertificateDer;
    use rustls_pki_types::pem::PemObject;

    #[test]
    fn the_bundle_parses_back_to_every_webpki_root_in_order() {
        let pem = super::render();
        let parsed: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem.as_bytes())
            .collect::<Result<_, _>>()
            .expect("the bundle parses as PEM");
        let roots = webpki_root_certs::TLS_SERVER_ROOT_CERTS;
        assert_eq!(parsed.len(), roots.len(), "one block per root");
        assert!(parsed.iter().zip(roots).all(|(got, want)| got == want));
    }
}
