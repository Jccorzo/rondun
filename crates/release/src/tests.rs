use super::*;
use ring::signature::{ED25519, UnparsedPublicKey};

/// Every target releases are built for.
fn all() -> Vec<String> {
    released_targets()
}

/// A fresh signing key made in the test.
fn signer() -> ReleaseSigner {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seed = Sha256::digest(format!("{n}-{}", std::process::id()));
    ReleaseSigner::from_seed_hex(&hex(&seed)).unwrap()
}

/// What a plain (not strict) ed25519 verify says: ring's, which the updater used before.
fn plain_verify(key: &[u8; 32], message: &[u8], signature: &[u8]) -> bool {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(message, signature)
        .is_ok()
}

/// Small-order points: the identity (order 1), the point of order 2, and one of order 4. The
/// other of order 4 is the all-zero key, the placeholder.
const SMALL_ORDER: [[u8; 32]; 3] = {
    let identity = {
        let mut k = [0; 32];
        k[0] = 1;
        k
    };
    let order_2 = {
        let mut k = [0xff; 32];
        k[0] = 0xec;
        k[31] = 0x7f;
        k
    };
    let order_4_neg = {
        let mut k = [0; 32];
        k[31] = 0x80;
        k
    };
    [identity, order_2, order_4_neg]
};

/// R = identity, s = 0: under a plain verify this is a valid signature, for a key of order 1
/// on every message, and for a key of order 4 on a quarter of them.
fn forged() -> [u8; 64] {
    let mut sig = [0; 64];
    sig[0] = 1;
    sig
}

#[test]
fn the_placeholder_key_refuses_with_a_plain_message() {
    assert_eq!(
        ReleaseKey::from_bytes(&[0; 32]),
        Err(KeyRefused::Placeholder)
    );
    assert_eq!(ReleaseKey::from_hex(""), Err(KeyRefused::Placeholder));
    assert_eq!(
        ReleaseKey::from_hex(&"0".repeat(64)),
        Err(KeyRefused::Placeholder)
    );
    assert_eq!(
        KeyRefused::Placeholder.says(),
        "Updates aren't signed yet. Install new versions with the installer."
    );
    // release.conf has no key yet; when the owner adds one this says so.
    if conf_value("UPDATE_KEY").is_empty() {
        assert_eq!(ReleaseKey::published(), Err(KeyRefused::Placeholder));
    } else {
        ReleaseKey::published().expect("release.conf's UPDATE_KEY is a usable key");
    }
}

#[test]
fn a_forged_signature_under_a_small_order_key_is_refused() {
    let identity = SMALL_ORDER[0];
    // The forgery is real: a plain verify takes it for any message.
    assert!(plain_verify(&identity, b"any program", &forged()));
    assert!(plain_verify(&identity, b"another program", &forged()));
    // And for the all-zero key on some message (when 4 divides the hash).
    let zero_forgeable =
        (0..64).any(|i| plain_verify(&[0; 32], format!("{i}").as_bytes(), &forged()));
    assert!(
        zero_forgeable,
        "a plain verify takes a forgery for the zero key"
    );

    assert_eq!(
        ReleaseKey::from_bytes(&[0; 32]),
        Err(KeyRefused::Placeholder)
    );
    for key in &SMALL_ORDER {
        assert_eq!(
            ReleaseKey::from_bytes(key),
            Err(KeyRefused::Weak),
            "{key:?}"
        );
        assert_eq!(ReleaseKey::from_hex(&hex(key)), Err(KeyRefused::Weak));
    }
}

#[test]
fn a_small_order_r_or_a_non_canonical_s_is_refused_under_a_good_key() {
    let s = signer();
    let key = s.key().unwrap();
    let message = b"a program";
    assert!(!key.verify(message, &hex(&forged())));
    // s + L: the same signature to a lax check, not canonical.
    let good = unhex(&s.sign_hex(message)).unwrap();
    const L: [u8; 32] = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let mut bumped = good.clone();
    let mut carry = 0u16;
    for i in 0..32 {
        let sum = u16::from(bumped[32 + i]) + u16::from(L[i]) + carry;
        bumped[32 + i] = sum as u8;
        carry = sum >> 8;
    }
    assert_eq!(carry, 0);
    assert!(!key.verify(message, &hex(&bumped)));
    assert!(key.verify(message, &hex(&good)));
}

#[test]
fn a_good_key_and_signature_pass() {
    let s = signer();
    let key = s.key().unwrap();
    let sig = s.sign_hex(b"a program");
    assert!(key.verify(b"a program", &sig));
    assert!(
        key.verify(b"a program", &format!("{sig}\n")),
        "a line break is fine"
    );
    assert!(!key.verify(b"another program", &sig));
    assert!(!signer().key().unwrap().verify(b"a program", &sig));
    assert!(!key.verify(b"a program", "not hex"));
    assert!(!key.verify(b"a program", &sig[..64]));
    // Plain ed25519: another library checks it too.
    assert!(plain_verify(
        &key.to_bytes(),
        b"a program",
        &unhex(&sig).unwrap()
    ));
    assert_eq!(ReleaseKey::from_hex(&key.to_hex()), Ok(key));
}

fn release_files() -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = released_targets()
        .iter()
        .map(|t| {
            (
                program_file_name("rondun", t),
                format!("program for {t}").into_bytes(),
            )
        })
        .collect();
    files.push((
        "rondun-x86_64-unknown-linux-musl.tar.gz".into(),
        b"archive".to_vec(),
    ));
    files.push(("install.sh".into(), b"#!/bin/sh".to_vec()));
    files.push(("SHA256SUMS".into(), b"sums".to_vec()));
    files
}

#[test]
fn the_list_names_each_program_file_and_is_signed() {
    let s = signer();
    let key = s.key().unwrap();
    let files = release_files();
    let out = build_list("1.2.3", "https://example.com/", &all(), &files, &s).unwrap();
    assert!(key.verify(&out.list, &out.signature));
    assert!(plain_verify(
        &key.to_bytes(),
        &out.list,
        &unhex(&out.signature).unwrap()
    ));

    let list: VersionList = serde_json::from_slice(&out.list).unwrap();
    let mut targets: Vec<&str> = list.versions.iter().map(|e| e.target.as_str()).collect();
    targets.sort_unstable();
    let mut want = released_targets();
    want.sort();
    assert_eq!(targets, want);
    assert!(
        targets.contains(&this_target().as_str()),
        "this system updates from it"
    );
    for e in &list.versions {
        let name = program_file_name("rondun", &e.target);
        let bytes = &files.iter().find(|(n, _)| *n == name).unwrap().1;
        assert_eq!(e.version, "1.2.3");
        assert_eq!(e.program, "rondun");
        assert_eq!(e.url, format!("https://example.com/download/1.2.3/{name}"));
        assert_eq!(e.size, bytes.len() as u64);
        assert_eq!(e.sha256, hex(&Sha256::digest(bytes)));
        assert!(key.verify(bytes, &e.signature), "{name}");
    }
    assert!(
        list.versions
            .iter()
            .any(|e| e.url.ends_with("rondun-x86_64-pc-windows-msvc.exe"))
    );
    // The same inputs give the same bytes.
    assert_eq!(
        build_list("1.2.3", "https://example.com", &all(), &files, &s).unwrap(),
        out
    );
}

#[test]
fn a_release_missing_a_program_or_an_address_signs_nothing() {
    let s = signer();
    let mut files = release_files();
    files.retain(|(n, _)| n != "rondun-aarch64-apple-darwin");
    let missing = build_list("1.2.3", "https://example.com", &all(), &files, &s).unwrap_err();
    assert!(missing.contains("rondun-aarch64-apple-darwin"), "{missing}");

    let files = release_files();
    let placeholder =
        build_list("1.2.3", "https://rondun.invalid", &all(), &files, &s).unwrap_err();
    assert!(placeholder.contains("no download address"), "{placeholder}");
    assert!(build_list("v1.2.3", "https://example.com", &all(), &files, &s).is_err());
    assert!(build_list("1.2.", "https://example.com", &all(), &files, &s).is_err());
}

#[test]
fn the_release_conf_names_both_places() {
    let p = ReleasePlaces::get();
    assert!(p.download_base.starts_with("https://"), "{p:?}");
    assert!(p.github_repository.contains('/'), "{p:?}");
}

#[test]
fn the_list_lives_under_the_download_base() {
    assert_eq!(
        versions_url("https://example.com/").unwrap(),
        "https://example.com/download/versions.json"
    );
    assert_eq!(
        versions_url("http://127.0.0.1:8080").unwrap(),
        "http://127.0.0.1:8080/download/versions.json"
    );
    for nothing in [
        "",
        "example.com",
        "https://rondun.invalid",
        "https://x.invalid/",
    ] {
        let why = versions_url(nothing).unwrap_err();
        assert!(why.contains("no download address"), "{nothing}: {why}");
    }
}

#[test]
fn hex_reads_back() {
    assert_eq!(unhex(&hex(&[0, 1, 254, 255])), Some(vec![0, 1, 254, 255]));
    assert_eq!(unhex("abc"), None);
    assert_eq!(unhex("zz"), None);
}

#[test]
fn a_release_for_some_systems_lists_those_and_the_mac_app() {
    let s = signer();
    let key = s.key().unwrap();
    let beta = vec![
        "aarch64-apple-darwin".to_owned(),
        "x86_64-unknown-linux-musl".to_owned(),
    ];
    let mut files: Vec<(String, Vec<u8>)> = release_files()
        .into_iter()
        .filter(|(n, _)| beta.iter().any(|t| n.contains(t.as_str())))
        .collect();
    files.push((mac_app_file_name("aarch64-apple-darwin"), b"app".to_vec()));
    let out = build_list("0.1.0", "https://example.com", &beta, &files, &s).unwrap();
    assert!(key.verify(&out.list, &out.signature));
    let list: VersionList = serde_json::from_slice(&out.list).unwrap();
    let got: Vec<(&str, &str)> = list
        .versions
        .iter()
        .map(|e| (e.program.as_str(), e.target.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("rondun", "aarch64-apple-darwin"),
            ("rondun", "x86_64-unknown-linux-musl"),
            ("rondun.app", "aarch64-apple-darwin"),
        ]
    );
    let app = &list.versions[2];
    assert_eq!(
        app.url,
        "https://example.com/download/0.1.0/rondun.app-aarch64-apple-darwin.tar.gz"
    );
    assert!(key.verify(b"app", &app.signature));

    // Without the app the release still signs; without a named target's program it doesn't.
    files.retain(|(n, _)| !n.starts_with("rondun.app-"));
    let out = build_list("0.1.0", "https://example.com", &beta, &files, &s).unwrap();
    let list: VersionList = serde_json::from_slice(&out.list).unwrap();
    assert_eq!(list.versions.len(), 2);
    files.retain(|(n, _)| !n.ends_with("linux-musl"));
    let missing = build_list("0.1.0", "https://example.com", &beta, &files, &s).unwrap_err();
    assert!(
        missing.contains("rondun-x86_64-unknown-linux-musl"),
        "{missing}"
    );
}

#[test]
fn a_release_names_only_known_targets() {
    let s = signer();
    let files = release_files();
    let odd = build_list(
        "1.2.3",
        "https://example.com",
        &["x86_64-unknown-linux-gnu".to_owned()],
        &files,
        &s,
    )
    .unwrap_err();
    assert!(odd.contains("isn't a target"), "{odd}");
    let none = build_list("1.2.3", "https://example.com", &[], &files, &s).unwrap_err();
    assert!(none.contains("names no target"), "{none}");
}

#[test]
fn release_conf_names_the_team_server_a_sign_in_goes_to() {
    let server = crate::team_server().expect("release.conf names TEAM_SERVER");
    assert!(server.starts_with("https://"), "{server}");
    assert!(!server.ends_with('/'), "{server}");
}
