use std::path::Path;
use std::process::Command;

#[test]
fn committed_header_matches_a_fresh_cbindgen_run() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/gen-header.sh");
    let output = Command::new("bash")
        .arg(&script)
        .arg("--check")
        .output()
        .expect("run gen-header.sh (needs cbindgen: use `nix develop`)");
    assert!(
        output.status.success(),
        "header drift:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
