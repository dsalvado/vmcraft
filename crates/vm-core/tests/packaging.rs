#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! The packaging files under `packaging/linux` name the product as `branding` does, so a
//! rename that misses one of them fails here rather than in a package.

use std::path::{Path, PathBuf};

use vm_core::branding::{
    AGENT_SERVICE, APP_ID, DIR_NAME, DISPLAY_NAME, INSTALL_DIR, NETWORK_HELPER, REPOSITORY,
};

fn packaging() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/linux")
}

fn read(name: &str) -> String {
    let path = packaging().join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn the_build_script_uses_the_product_s_names() {
    let script = read("package.sh");
    assert!(script.contains(&format!("\nAPP_ID={APP_ID}\n")));
    assert!(script.contains(&format!("\nNAME={DIR_NAME}\n")));
    assert!(script.contains(&format!("\nINSTALL_DIR={INSTALL_DIR}\n")));
    assert!(script.contains(&format!(
        "PROGRAMS=({DIR_NAME} {DIR_NAME}-cli {AGENT_SERVICE} {NETWORK_HELPER})"
    )));
    assert!(script.contains(&format!("systemd/system/{NETWORK_HELPER}.service")));
    assert!(script.contains(&format!("systemd/user/{AGENT_SERVICE}.service")));
}

#[test]
fn the_desktop_entry_and_appstream_file_carry_the_app_id() {
    let desktop = read(&format!("{APP_ID}.desktop"));
    assert!(desktop.contains(&format!("\nName={DISPLAY_NAME}\n")));
    assert!(desktop.contains(&format!("\nIcon={APP_ID}\n")));
    // The window's id, which desktops match the entry by.
    assert!(desktop.contains(&format!("\nStartupWMClass={APP_ID}\n")));
    assert!(desktop.contains(&format!("\nExec={DIR_NAME}\n")));
    let metainfo = read(&format!("{APP_ID}.metainfo.xml.in"));
    assert!(metainfo.contains(&format!("<id>{APP_ID}</id>")));
    assert!(metainfo.contains(&format!(
        "<launchable type=\"desktop-id\">{APP_ID}.desktop</launchable>"
    )));
    assert!(metainfo.contains(&format!("<url type=\"homepage\">{REPOSITORY}</url>")));
    assert!(metainfo.contains(&format!(
        "<url type=\"help\">{}</url>",
        vm_core::guide::contents()
    )));
}

#[test]
fn the_package_s_scripts_and_the_app_run_name_the_installed_programs() {
    let helper = format!("helper={INSTALL_DIR}/bin/{NETWORK_HELPER}\n");
    for script in ["postinstall.sh", "preremove.sh"] {
        assert!(read(script).contains(&helper), "{script}");
    }
    let nfpm = read("nfpm.yaml");
    assert!(nfpm.contains(&format!("\nname: {DIR_NAME}\n")));
    for program in [DIR_NAME, &format!("{DIR_NAME}-cli"), AGENT_SERVICE] {
        assert!(
            nfpm.contains(&format!(
                "  - src: {INSTALL_DIR}/bin/{program}\n    dst: /usr/bin/{program}\n"
            )),
            "{program}"
        );
    }
    let app_run = read("AppRun");
    assert!(app_run.contains(&format!(
        "  {AGENT_SERVICE} | {DIR_NAME}-cli | {NETWORK_HELPER})"
    )));
    assert!(app_run.contains(&format!("exec \"$here/usr/bin/{DIR_NAME}\" \"$@\"")));
}

#[test]
fn the_package_tests_check_the_product_s_files() {
    let checks = read("test-install-checks.sh");
    assert!(checks.contains(&format!("\nHELPER={NETWORK_HELPER}\n")));
    assert!(checks.contains(&format!(
        "\nPOLICY=/usr/share/polkit-1/actions/{APP_ID}.network.policy\n"
    )));
    assert!(checks.contains(&format!("{AGENT_SERVICE} --install-service")));
    assert!(checks.contains(&format!("systemd/user/{AGENT_SERVICE}.service")));
    assert!(checks.contains(&format!("! test -e {INSTALL_DIR} ")));
    assert!(checks.contains(&format!("{DIR_NAME}-cli host readiness --json")));
}
