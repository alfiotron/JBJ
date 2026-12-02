//! Public keys that verify JBJ licence files, selected by the `kid` of each licence.
//! Written by `jbj-license keygen` (tools/jbj-license): add a key there, never by hand.
//! k1 = key in use, k2 = reserve key kept apart (used only if k1 is lost or stolen).

use jbj_licence::PublicKey;

pub const PUBLIC_KEYS: &[PublicKey] = &[
    // BEGIN JBJ PUBLIC KEYS
    PublicKey { kid: "k1", key: [190, 150, 243, 228, 101, 48, 105, 149, 51, 38, 234, 133, 48, 158, 246, 150, 37, 197, 76, 155, 209, 140, 6, 6, 193, 243, 165, 228, 168, 218, 9, 222] },
    PublicKey { kid: "k2", key: [34, 135, 67, 63, 202, 170, 97, 82, 135, 25, 235, 195, 20, 167, 79, 202, 242, 61, 12, 226, 241, 158, 91, 73, 195, 36, 127, 116, 235, 253, 234, 136] },
    // END JBJ PUBLIC KEYS
];
