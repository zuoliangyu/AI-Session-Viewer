use tauri::command;
use tauri::utils::{config::BundleType, platform::bundle_type};

/// Detect whether the app is running as an installed version or portable
/// version. The choice routes the in-app updater (installed → MSI/NSIS
/// auto-update; portable → just open the GitHub release page), so being
/// wrong here breaks updates.
///
/// - Windows: the bundler stamps the executable it packs into an MSI or NSIS
///   installer with the bundle type → "installed". It restores the unstamped
///   executable in `target/release` after each installer, which is the one
///   the release workflow zips → "portable". The updater plugin reads the
///   same stamp to pick the `.msi` or `.exe` package. An NSIS uninstaller
///   next to the exe also counts as "installed": the stamp is best effort
///   (the bundler only warns when it cannot write it).
/// - macOS / Linux: always "installed" (no portable distribution shipped).
///
/// History: until v3.8.1 only `uninstall.exe` was checked. MSI installs have
/// no such file, so they were treated as portable and never auto-updated.
///
/// History: v2.12.0 tried to additionally cross-check a registry uninstall
/// key under the bundle identifier. That broke real NSIS-installed users
/// because Tauri's NSIS template doesn't write the key under exactly that
/// name across all Tauri versions, so the check returned `false` for
/// genuine installs and silently downgraded everyone to the
/// "open GitHub Release page" path. Reverted in v2.12.2 — the
/// hypothetical "drop a fake uninstall.exe to fool the updater" attack
/// is not worth breaking the working majority.
#[command]
pub fn get_install_type() -> String {
    let installed = !cfg!(target_os = "windows")
        || has_installer_stamp(bundle_type())
        || has_nsis_uninstaller();
    let install_type = if installed { "installed" } else { "portable" };
    install_type.to_string()
}

fn has_installer_stamp(bundle: Option<BundleType>) -> bool {
    matches!(bundle, Some(BundleType::Msi | BundleType::Nsis))
}

fn has_nsis_uninstaller() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.with_file_name("uninstall.exe").exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_installers_count_as_stamped() {
        assert!(has_installer_stamp(Some(BundleType::Msi)));
        assert!(has_installer_stamp(Some(BundleType::Nsis)));
        // The portable zip ships the executable the bundler left unstamped.
        assert!(!has_installer_stamp(None));
    }
}
