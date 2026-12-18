//! Ids. The formats are the ones the data folder already holds (a Python server wrote them),
//! so existing data stays valid.

use rand::RngCore;

/// A record id: 16 hex characters (chats, messages, batches, pull requests).
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..16].to_string()
}

/// `n` random bytes as hex (session ids are 4 bytes, account ids 3).
pub fn token_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::rng().fill_bytes(&mut b);
    hex::encode(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let id = new_id();
        assert_eq!(id.len(), 16);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(token_hex(4).len(), 8);
        assert_ne!(token_hex(8), token_hex(8));
    }
}
