//! A local recording proxy: forwards HTTP traffic from clients on this machine to
//! their targets and keeps a redacted, capped record of each exchange for a HAR file.

#[allow(dead_code)]
mod upstream;

#[allow(dead_code)]
mod redact;
