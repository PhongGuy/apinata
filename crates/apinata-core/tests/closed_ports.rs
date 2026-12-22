//! The refusing port the suite's failure tests aim at must stay refusing: no parallel test's
//! server may bind it, whatever reuse option that server's socket sets.

use crate::common::dead_port;
use std::io::ErrorKind;
use std::net::TcpStream;

#[test]
fn a_dead_port_refuses_connections() {
    let port = dead_port();
    let error = TcpStream::connect(("127.0.0.1", port)).expect_err("nothing may answer");
    assert_eq!(error.kind(), ErrorKind::ConnectionRefused, "{error}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_dead_port_cannot_be_bound_again() {
    let port = dead_port();
    // std sets SO_REUSEADDR on Unix listeners, which is how a server would slip in.
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err());
    let reusing =
        socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).expect("socket");
    reusing.set_reuse_address(true).expect("reuse");
    let taken = reusing
        .bind(&std::net::SocketAddr::from(([127, 0, 0, 1], port)).into())
        .and_then(|()| reusing.listen(1));
    assert!(taken.is_err(), "a reusing socket listened on the dead port");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_dead_port_cannot_be_bound_again_by_tokio() {
    let port = dead_port();
    assert!(
        tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .is_err()
    );
}
