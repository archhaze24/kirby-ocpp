/// A fresh in-memory password for a loopback Basic Auth handshake.
pub fn test_password() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
