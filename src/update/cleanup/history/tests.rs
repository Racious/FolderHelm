use std::collections::BTreeSet;

use super::*;

const A: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const B: &str = "ff112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const OLD: Version = Version::new(0, 1, 0);
const NEW: Version = Version::new(0, 1, 1);

/// 正式資料每次編譯都要成立：由舊到新、不重複，而且都比這一版舊。
#[test]
fn the_built_in_history_is_consistent() {
    assert!(RELEASES.is_sorted_by(|a, b| a.version < b.version));
    let hashes: BTreeSet<_> = RELEASES.iter().map(|release| release.sha256).collect();
    assert_eq!(hashes.len(), RELEASES.len());
    for release in RELEASES {
        assert!(release.size > 0 && release.version < Version::current());
    }
}

#[test]
fn fingerprints_are_read_exactly() {
    let release = Release::new(OLD, 3, A);
    assert_eq!(release.sha256[..4], [0x00, 0x11, 0x22, 0x33]);
    assert_eq!(release.sha256[31], 0xff);
    for wrong in [&A[1..], &A.to_uppercase(), &A.replace('0', "g"), ""] {
        assert!(std::panic::catch_unwind(|| Release::new(OLD, 3, wrong)).is_err());
    }
}

#[test]
fn only_a_single_exact_match_counts() {
    let a = Release::new(OLD, 3, A);
    let matches = |history: &[Release]| is_released(history, OLD, 3, &a.sha256);
    let unrelated = Release::new(NEW, 3, B);
    assert!(matches(&[a]) && matches(&[a, unrelated]) && matches(&[unrelated, a]));
    assert!(!matches(&[]) && !matches(&[unrelated]));
    for wrong in [
        Release::new(NEW, 3, A),
        Release::new(OLD, 4, A),
        Release::new(OLD, 3, B),
    ] {
        assert!(!matches(&[wrong]), "{wrong:?}");
        // 另有一筆正確的，仍然互相矛盾。
        assert!(!matches(&[a, wrong]) && !matches(&[wrong, a]), "{wrong:?}");
    }
    assert!(!matches(&[a, a]));
}
