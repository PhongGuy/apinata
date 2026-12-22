//! A 127.0.0.1 port that refuses connections, for the tests of a request that cannot connect.
//! Each crate's test support includes this file, so every suite shares one definition.
#![allow(dead_code)] // each including suite uses a different subset

/// A port on 127.0.0.1 that refuses every connection. On Linux its socket stays bound, never
/// listening, for the whole process, so no parallel test's server can take the port over.
/// macOS silently drops a SYN to a bound socket that does not listen, so a connect would hang:
/// there, and on Windows (unverified), the port is bound and released, which refuses but may
/// be reused.
pub fn dead_port() -> u16 {
    #[cfg(target_os = "linux")]
    {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
        socket
            .bind(&std::net::SocketAddr::from(([127, 0, 0, 1], 0)).into())
            .expect("bind");
        let port = socket
            .local_addr()
            .expect("addr")
            .as_socket()
            .expect("ip")
            .port();
        std::mem::forget(socket);
        port
    }
    #[cfg(not(target_os = "linux"))]
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    }
}

/// `http://127.0.0.1:<port>` on a [`dead_port`].
pub fn dead_url() -> String {
    format!("http://127.0.0.1:{}", dead_port())
}
