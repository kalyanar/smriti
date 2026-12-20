//! WhatsApp export parsing (feature `wa`): `_chat.txt` text to messages, with the date order read from the file or asked
//! of the owner, deterministic digests and one record per message. Pure: the host reads the files. The importer into a
//! self-store is [`crate::brain::own::import_chat`].
pub mod parse;

pub use parse::{
    DateOrder, Evidence, Export, Family, Media, MediaKind, Msg, MsgKind, Options, ParseError,
    Parsed, Question, normalised, parse,
};

use alloc::string::String;
use sha2::{Digest, Sha256};

/// SHA-256.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}
