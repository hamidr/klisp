use klisp_capi::{
    KLISP_ABI_VERSION, KLISP_FEATURE_BIT_FS_LOADER, KLISP_FEATURE_BIT_INCLUDE,
    KLISP_FEATURE_BIT_IO, KLISP_FEATURE_BIT_MACROS, KLISP_FEATURE_BIT_MODULES,
    KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_OK, KLISP_STATUS_PANIC, klisp_abi_version,
    klisp_features,
};

fn compiled_feature_bits() -> u32 {
    [
        (cfg!(feature = "io"), KLISP_FEATURE_BIT_IO),
        (cfg!(feature = "macros"), KLISP_FEATURE_BIT_MACROS),
        (cfg!(feature = "modules"), KLISP_FEATURE_BIT_MODULES),
        (cfg!(feature = "include"), KLISP_FEATURE_BIT_INCLUDE),
        (cfg!(feature = "fs-loader"), KLISP_FEATURE_BIT_FS_LOADER),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .fold(0, |bits, (_, bit)| bits | bit)
}

#[test]
fn abi_version_call_returns_the_header_constant() {
    assert_eq!(klisp_abi_version(), KLISP_ABI_VERSION);
}

#[test]
fn abi_version_tracks_the_crate_minor_while_on_0x() {
    assert_eq!(env!("CARGO_PKG_VERSION_MAJOR"), "0");
    let minor: u32 = env!("CARGO_PKG_VERSION_MINOR").parse().unwrap();
    assert_eq!(KLISP_ABI_VERSION, minor);
}

#[test]
fn features_call_reports_exactly_the_compiled_cargo_features() {
    assert_eq!(klisp_features(), compiled_feature_bits());
}

#[test]
fn feature_bits_are_distinct_single_bits() {
    let bits = [
        KLISP_FEATURE_BIT_IO,
        KLISP_FEATURE_BIT_MACROS,
        KLISP_FEATURE_BIT_MODULES,
        KLISP_FEATURE_BIT_INCLUDE,
        KLISP_FEATURE_BIT_FS_LOADER,
    ];
    assert!(bits.iter().all(|bit| bit.count_ones() == 1));
    assert_eq!(bits.iter().fold(0, |all, bit| all | bit).count_ones(), 5);
}

#[test]
fn status_ok_is_zero_and_failure_statuses_are_distinct() {
    assert_eq!(KLISP_STATUS_OK, 0);
    let failures = [KLISP_STATUS_INVALID_ARGUMENT, KLISP_STATUS_PANIC];
    assert!(failures.iter().all(|status| *status != KLISP_STATUS_OK));
    assert_ne!(failures[0], failures[1]);
}
