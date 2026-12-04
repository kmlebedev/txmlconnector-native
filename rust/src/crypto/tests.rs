use super::*;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// The DLL answered challenge 0102030405060708 for password TESTPASS with this proof
// (RQ_PWD trace "B8:x211cf3ef536a73bf", experiment against a local stub).
#[test]
fn password_proof_matches_dll() {
    let c = Cipher::new(&password_key("TESTPASS")).unwrap();
    let mut got = [1u8, 2, 3, 4, 5, 6, 7, 8];
    c.gamma(DEFAULT_SYNC, &mut got);
    assert_eq!(hex(&got), "211cf3ef536a73bf");
}

#[test]
fn gamma_is_involution() {
    let c = Cipher::new(&DEFAULT_KEY).unwrap();
    let src: Vec<u8> = b"transaq!".repeat(5)[..37].to_vec();
    let mut enc = src.clone();
    c.gamma(DEFAULT_SYNC, &mut enc);
    assert_ne!(enc, src);
    c.gamma(DEFAULT_SYNC, &mut enc);
    assert_eq!(enc, src);
}

#[test]
fn cfb_round_trip_in_place() {
    let c = Cipher::new(&DEFAULT_KEY).unwrap();
    for n in [0usize, 1, 7, 8, 9, 40, 41] {
        let src: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
        let mut buf = src.clone();
        c.cfb_encrypt(DEFAULT_SYNC, &mut buf);
        c.cfb_decrypt(DEFAULT_SYNC, &mut buf);
        assert_eq!(buf, src, "n={n}");
    }
}

#[test]
fn password_key_length() {
    assert_eq!(password_key("").len(), KEY_SIZE);
}

#[test]
fn new_rejects_bad_key_length() {
    assert!(Cipher::new(&[0u8; 31]).is_err());
}
