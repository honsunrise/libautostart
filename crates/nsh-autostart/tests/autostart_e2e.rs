//! Real integration and E2E tests for `nsh-autostart` (zero mocks).

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use nsh_autostart::atomic_write;
use nsh_autostart::{Autostart, AutostartConfig, AutostartStore, LaunchAgentStore};
#[cfg(target_os = "linux")]
use nsh_autostart::{format_desktop_entry, parse_desktop_entry};
use nsh_core::access::{Access, Capabilities, TrustedPaths};
use nsh_core::element::{Quotas, System, codes, declarations};

fn make_system_with_grant(declared_app: bool, granted_app: Option<bool>) -> System {
    let mut declared = Capabilities::default();
    declared.application = declared_app;
    let granted = granted_app.map(|app| {
        let mut caps = Capabilities::default();
        caps.application = app;
        caps
    });
    System::new(
        Arc::new(Access { declared, granted }),
        None,
        TrustedPaths::default(),
        Quotas::default(),
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn make_system(application: bool) -> System {
    make_system_with_grant(application, None)
}

#[cfg(target_os = "linux")]
fn run_command_retry_etxtbsy(cmd: &mut std::process::Command) -> std::process::Output {
    for _ in 0..50 {
        match cmd.output() {
            Ok(out) => return out,
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            },
            Err(err) => panic!("failed to spawn test binary: {err}"),
        }
    }
    cmd.output().expect("spawn test binary after ETXTBSY retries")
}

#[test]
fn capability_enforcement_rejects_denied_on_all_platforms() {
    let undeclared = make_system_with_grant(false, None);
    let declared_ungranted = make_system_with_grant(true, Some(false));
    let granted = make_system_with_grant(true, Some(true));
    let cfg = AutostartConfig {
        id: "dev.nsh.denied".to_owned(),
        name: "NSH Denied".to_owned(),
        executable: Some("/usr/bin/env".to_owned()),
        args: Some(vec!["true".to_owned()]),
        hidden: Some(false),
        comment: None,
    };

    for denied in [undeclared, declared_ungranted] {
        assert_eq!(
            Autostart::available(denied.clone())
                .expect_err("denied available")
                .code(),
            Some(codes::ACCESS_DENIED)
        );
        assert_eq!(
            Autostart::enable(cfg.clone(), denied.clone())
                .expect_err("denied enable")
                .code(),
            Some(codes::ACCESS_DENIED)
        );
        assert_eq!(
            Autostart::status(cfg.id.clone(), denied.clone())
                .expect_err("denied status")
                .code(),
            Some(codes::ACCESS_DENIED)
        );
        assert_eq!(
            Autostart::is_enabled(cfg.id.clone(), denied.clone())
                .expect_err("denied isEnabled")
                .code(),
            Some(codes::ACCESS_DENIED)
        );
        assert_eq!(
            Autostart::disable(cfg.id.clone(), denied.clone())
                .expect_err("denied disable")
                .code(),
            Some(codes::ACCESS_DENIED)
        );
        assert_eq!(
            Autostart::set_enabled(cfg.clone(), false, denied)
                .expect_err("denied setEnabled")
                .code(),
            Some(codes::ACCESS_DENIED)
        );
    }

    assert_eq!(
        Autostart::available(granted).expect("granted available"),
        nsh_autostart::is_supported()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn capability_enforcement_rejects_denied_and_allows_granted_in_isolated_xdg() {
    const CHILD_ENV: &str = "NSH_AUTOSTART_XDG_CHILD";

    if let Some(xdg_root_os) = std::env::var_os(CHILD_ENV) {
        let xdg_root = PathBuf::from(xdg_root_os);
        let denied = make_system(false);
        let granted = make_system(true);

        let cfg = AutostartConfig {
            id: "dev.nsh.e2e".to_owned(),
            name: "NSH E2E".to_owned(),
            executable: Some("/usr/bin/env".to_owned()),
            args: Some(vec!["true".to_owned()]),
            hidden: Some(false),
            comment: Some("E2E test entry".to_owned()),
        };

        // Denied system rejects every capability-gated method.
        let err_avail = Autostart::available(denied.clone()).expect_err("denied available");
        assert_eq!(err_avail.code(), Some(codes::ACCESS_DENIED));
        let err_enable = Autostart::enable(cfg.clone(), denied.clone()).expect_err("denied enable");
        assert_eq!(err_enable.code(), Some(codes::ACCESS_DENIED));
        let err_status = Autostart::status(cfg.id.clone(), denied.clone()).expect_err("denied status");
        assert_eq!(err_status.code(), Some(codes::ACCESS_DENIED));
        let err_is = Autostart::is_enabled(cfg.id.clone(), denied.clone()).expect_err("denied isEnabled");
        assert_eq!(err_is.code(), Some(codes::ACCESS_DENIED));
        let err_disable = Autostart::disable(cfg.id.clone(), denied).expect_err("denied disable");
        assert_eq!(err_disable.code(), Some(codes::ACCESS_DENIED));

        // Granted system writes into isolated XDG_CONFIG_HOME.
        assert!(Autostart::available(granted.clone()).expect("granted available"));
        assert!(!Autostart::is_enabled(cfg.id.clone(), granted.clone()).expect("initially false"));
        let enabled_status = Autostart::enable(cfg.clone(), granted.clone()).expect("granted enable");
        assert!(enabled_status.enabled);
        assert!(enabled_status.supported);
        assert_eq!(enabled_status.scope, "user");
        let entry_path = PathBuf::from(enabled_status.entry_path.expect("entry_path"));
        assert!(entry_path.starts_with(&xdg_root));
        assert!(entry_path.is_file());
        assert!(Autostart::is_enabled(cfg.id.clone(), granted.clone()).expect("now enabled"));

        let off = Autostart::set_enabled(cfg.clone(), false, granted.clone()).expect("set_enabled(false)");
        assert!(!off.enabled);
        assert!(!entry_path.exists());
        assert!(!Autostart::is_enabled(cfg.id, granted).expect("disabled again"));
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("capability_enforcement_rejects_denied_and_allows_granted_in_isolated_xdg")
        .env(CHILD_ENV, tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .output()
        .expect("spawn isolated autostart subprocess");

    assert!(
        output.status.success(),
        "isolated autostart subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn typescript_declarations_include_autostart_module() {
    let reg = nsh_autostart::registry();
    assert_eq!(reg.specifier(), Some("nsh-autostart"));
    let dts = declarations(&reg, &[]);
    assert!(dts.contains("Autostart"), "{dts}");
    assert!(dts.contains("available(): boolean"), "{dts}");
    assert!(dts.contains("isEnabled("), "{dts}");
    assert!(dts.contains("status("), "{dts}");
    assert!(dts.contains("enable("), "{dts}");
    assert!(dts.contains("disable("), "{dts}");
    assert!(dts.contains("setEnabled("), "{dts}");
    assert!(dts.contains("AutostartConfig"), "{dts}");
    assert!(dts.contains("AutostartStatus"), "{dts}");
}

#[cfg(target_os = "linux")]
#[test]
fn relative_xdg_config_home_falls_back_to_home_config() {
    const CHILD_ENV: &str = "NSH_AUTOSTART_REL_XDG_CHILD";
    if let Some(home_os) = std::env::var_os(CHILD_ENV) {
        let granted = make_system(true);
        let cfg = AutostartConfig {
            id: "dev.nsh.relxdg".to_owned(),
            name: "RelXdg".to_owned(),
            executable: Some("/bin/sh".to_owned()),
            args: None,
            hidden: Some(false),
            comment: None,
        };
        let status = Autostart::enable(cfg.clone(), granted.clone()).expect("enable falls back to HOME");
        let expected_dir = PathBuf::from(home_os).join(".config").join("autostart");
        let entry_path = PathBuf::from(status.entry_path.expect("entry_path"));
        assert!(
            entry_path.starts_with(&expected_dir),
            "expected path under {}, got {}",
            expected_dir.display(),
            entry_path.display()
        );
        assert!(Autostart::is_enabled(cfg.id.clone(), granted.clone()).expect("enabled"));
        Autostart::disable(cfg.id, granted).expect("disable");
        return;
    }

    let home_dir = tempfile::tempdir().expect("home tempdir");
    let cwd_dir = tempfile::tempdir().expect("cwd tempdir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .current_dir(cwd_dir.path())
        .arg("--exact")
        .arg("relative_xdg_config_home_falls_back_to_home_config")
        .env(CHILD_ENV, home_dir.path())
        .env("HOME", home_dir.path())
        .env("XDG_CONFIG_HOME", "relative/xdg")
        .output()
        .expect("spawn rel xdg subprocess");
    assert!(
        output.status.success(),
        "relative XDG subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!cwd_dir.path().join("relative").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn xdg_e2e_system_entry_disable_and_set_enabled_false_stay_disabled() {
    const CHILD_ENV: &str = "NSH_AUTOSTART_SYS_XDG_CHILD";

    if let Some(user_root_os) = std::env::var_os(CHILD_ENV) {
        let user_root = PathBuf::from(user_root_os);
        let granted = make_system(true);
        let cfg = AutostartConfig {
            id: "dev.nsh.sys-e2e".to_owned(),
            name: "Sys E2E".to_owned(),
            executable: Some("/bin/sh".to_owned()),
            args: None,
            hidden: Some(false),
            comment: None,
        };

        // Pre-populated system entry is reported enabled; user Hidden=true override is not yet present.
        let initial = Autostart::status(cfg.id.clone(), granted.clone()).expect("initial status");
        assert!(initial.enabled);
        assert!(Autostart::is_enabled(cfg.id.clone(), granted.clone()).expect("initial is_enabled"));

        // Disable writes user Hidden=true override; status and isEnabled report false.
        Autostart::disable(cfg.id.clone(), granted.clone()).expect("disable system entry");
        let after_disable = Autostart::status(cfg.id.clone(), granted.clone()).expect("status after disable");
        assert!(!after_disable.enabled);
        let override_path = user_root.join("autostart").join("dev.nsh.sys-e2e.desktop");
        assert!(override_path.is_file());
        assert_eq!(after_disable.entry_path.as_deref(), override_path.to_str());

        // Calling disable again while override exists keeps it disabled (does not re-enable system entry).
        Autostart::disable(cfg.id.clone(), granted.clone()).expect("repeat disable");
        assert!(!Autostart::is_enabled(cfg.id.clone(), granted.clone()).expect("still disabled"));
        assert!(override_path.is_file());

        // Re-enable overrides back to enabled; setEnabled(false) writes Hidden=true override again.
        let re_enabled = Autostart::enable(cfg.clone(), granted.clone()).expect("re-enable");
        assert!(re_enabled.enabled);
        let off = Autostart::set_enabled(cfg.clone(), false, granted.clone()).expect("set_enabled(false)");
        assert!(!off.enabled);
        assert!(!Autostart::is_enabled(cfg.id.clone(), granted.clone()).expect("disabled after set_enabled"));
        assert!(override_path.is_file());

        // User-only entry without system counterpart is still deleted on disable.
        let user_cfg = AutostartConfig {
            id: "dev.nsh.user-e2e".to_owned(),
            ..cfg
        };
        let enabled_user = Autostart::enable(user_cfg.clone(), granted.clone()).expect("enable user-only");
        let user_file = PathBuf::from(enabled_user.entry_path.expect("user entry_path"));
        assert!(user_file.is_file());
        Autostart::disable(user_cfg.id.clone(), granted.clone()).expect("disable user-only");
        assert!(!user_file.exists());
        let user_off = Autostart::status(user_cfg.id, granted).expect("status user-only after disable");
        assert!(!user_off.enabled);
        assert_eq!(user_off.entry_path, None);
        return;
    }

    let user_dir = tempfile::tempdir().expect("user xdg tempdir");
    let sys_dir = tempfile::tempdir().expect("sys xdg tempdir");
    let sys_autostart = sys_dir.path().join("autostart");
    std::fs::create_dir_all(&sys_autostart).expect("create sys autostart dir");
    let sys_desktop =
        format_desktop_entry("Sys E2E", "/bin/sh", &[], false, None).expect("format sys desktop");
    std::fs::write(sys_autostart.join("dev.nsh.sys-e2e.desktop"), sys_desktop).expect("write sys desktop");

    // Include a relative entry in XDG_CONFIG_DIRS to verify relative paths are ignored per XDG spec.
    let xdg_dirs = std::env::join_paths([PathBuf::from("relative/ignored"), sys_dir.path().to_path_buf()])
        .expect("join XDG_CONFIG_DIRS");

    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("xdg_e2e_system_entry_disable_and_set_enabled_false_stay_disabled")
        .env(CHILD_ENV, user_dir.path())
        .env("XDG_CONFIG_HOME", user_dir.path())
        .env("XDG_CONFIG_DIRS", xdg_dirs)
        .output()
        .expect("spawn sys xdg subprocess");
    assert!(
        output.status.success(),
        "sys xdg subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn relative_home_is_rejected_as_unavailable_for_xdg_and_macos() {
    const CHILD_ENV: &str = "NSH_AUTOSTART_REL_HOME_CHILD";
    if std::env::var_os(CHILD_ENV).is_some() {
        let xdg_err = AutostartStore::from_env().expect_err("relative HOME must reject XDG store");
        assert_eq!(xdg_err.code(), codes::UNAVAILABLE);

        let mac_err = LaunchAgentStore::from_home().expect_err("relative HOME must reject LaunchAgent store");
        assert_eq!(mac_err.code(), codes::UNAVAILABLE);

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let granted = make_system(true);
            assert!(
                !Autostart::available(granted.clone()).expect("available with relative HOME"),
                "available() must return false when config root cannot be resolved"
            );
            let cfg = AutostartConfig {
                id: "dev.nsh.relhome".to_owned(),
                name: "RelHome".to_owned(),
                executable: Some("/usr/bin/true".to_owned()),
                args: None,
                hidden: Some(false),
                comment: None,
            };
            let err = Autostart::enable(cfg, granted).expect_err("relative HOME enable must fail");
            assert_eq!(err.code(), Some(codes::UNAVAILABLE));
        }
        return;
    }

    let cwd_dir = tempfile::tempdir().expect("cwd tempdir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .current_dir(cwd_dir.path())
        .arg("--exact")
        .arg("relative_home_is_rejected_as_unavailable_for_xdg_and_macos")
        .env(CHILD_ENV, "1")
        .env("HOME", "relative-home")
        .env("XDG_CONFIG_HOME", "relative-xdg")
        .output()
        .expect("spawn relative HOME subprocess");
    assert!(
        output.status.success(),
        "relative HOME subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!cwd_dir.path().join("relative-home").exists());
    assert!(!cwd_dir.path().join("relative-xdg").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_xdg_config_home_returns_none_entry_path_and_disables_cleanly() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    const CHILD_ENV: &str = "NSH_AUTOSTART_NON_UTF8_XDG_CHILD";
    if let Some(xdg_root_os) = std::env::var_os(CHILD_ENV) {
        let xdg_root = PathBuf::from(xdg_root_os);
        let granted = make_system(true);
        let cfg = AutostartConfig {
            id: "dev.nsh.nonutf8".to_owned(),
            name: "NonUtf8".to_owned(),
            executable: Some("/bin/sh".to_owned()),
            args: None,
            hidden: Some(false),
            comment: None,
        };

        let enabled = Autostart::enable(cfg.clone(), granted.clone()).expect("enable under non-UTF-8 XDG");
        assert!(enabled.enabled);
        assert_eq!(
            enabled.entry_path, None,
            "non-UTF-8 path must return entry_path: None instead of lossy U+FFFD string"
        );

        let actual_file = xdg_root.join("autostart").join("dev.nsh.nonutf8.desktop");
        assert!(actual_file.is_file(), "desktop file must exist at real non-UTF-8 path");

        let status = Autostart::status(cfg.id.clone(), granted.clone()).expect("status under non-UTF-8 XDG");
        assert!(status.enabled);
        assert_eq!(status.entry_path, None);

        Autostart::disable(cfg.id.clone(), granted.clone()).expect("disable under non-UTF-8 XDG");
        assert!(!actual_file.exists(), "disable must remove file at real non-UTF-8 path");
        let after = Autostart::status(cfg.id, granted).expect("status after disable");
        assert!(!after.enabled);
        assert_eq!(after.entry_path, None);
        return;
    }

    let base = tempfile::tempdir().expect("base tempdir");
    let mut non_utf8_name = b"xdg-\xff-dir".to_vec();
    let non_utf8_dir = base
        .path()
        .join(OsString::from_vec(std::mem::take(&mut non_utf8_name)));
    std::fs::create_dir_all(&non_utf8_dir).expect("create non-UTF-8 dir");

    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("non_utf8_xdg_config_home_returns_none_entry_path_and_disables_cleanly")
        .env(CHILD_ENV, &non_utf8_dir)
        .env("XDG_CONFIG_HOME", &non_utf8_dir)
        .output()
        .expect("spawn non-UTF-8 XDG subprocess");
    assert!(
        output.status.success(),
        "non-UTF-8 XDG subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_e2e_status_reflects_keep_alive_and_run_at_load() {
    const CHILD_ENV: &str = "NSH_AUTOSTART_MAC_KEEPALIVE_CHILD";

    if let Some(home_os) = std::env::var_os(CHILD_ENV) {
        let store = LaunchAgentStore::with_dir(PathBuf::from(home_os).join("Library").join("LaunchAgents"));
        let granted = make_system(true);

        let write_plist = |id: &str, body: &str| {
            let path = store.entry_path(id).expect("entry path");
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{id}</string>\n  <key>Program</key><string>/usr/bin/true</string>\n  {body}\n</dict></plist>\n"
            );
            atomic_write(&path, xml.as_bytes()).expect("write plist");
        };

        write_plist("dev.nsh.ka-true", "<key>KeepAlive</key><true/>");
        write_plist("dev.nsh.ka-false", "<key>KeepAlive</key><false/>");
        write_plist("dev.nsh.ral-true", "<key>RunAtLoad</key><true/>");
        write_plist("dev.nsh.dis-ral", "<key>RunAtLoad</key><true/><key>Disabled</key><true/>");
        write_plist("dev.nsh.dis-ka", "<key>KeepAlive</key><true/><key>Disabled</key><true></true>");
        write_plist(
            "dev.nsh.dis-succ",
            "<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict><key>Disabled</key><true/>",
        );
        write_plist("dev.nsh.dis-false", "<key>RunAtLoad</key><true/><key>Disabled</key><false/>");
        write_plist(
            "dev.nsh.dis-nested",
            "<key>RunAtLoad</key><true/><key>EnvironmentVariables</key><dict><key>Disabled</key><true/></dict>",
        );

        assert!(
            Autostart::status("dev.nsh.ka-true".to_owned(), granted.clone())
                .expect("status KeepAlive=true")
                .enabled
        );
        assert!(
            !Autostart::status("dev.nsh.ka-false".to_owned(), granted.clone())
                .expect("status KeepAlive=false")
                .enabled
        );
        assert!(
            Autostart::status("dev.nsh.ral-true".to_owned(), granted.clone())
                .expect("status RunAtLoad=true")
                .enabled
        );
        assert!(
            !Autostart::status("dev.nsh.dis-ral".to_owned(), granted.clone())
                .expect("status Disabled=true + RunAtLoad")
                .enabled
        );
        assert!(
            !Autostart::status("dev.nsh.dis-ka".to_owned(), granted.clone())
                .expect("status Disabled=true + KeepAlive")
                .enabled
        );
        assert!(
            !Autostart::status("dev.nsh.dis-succ".to_owned(), granted.clone())
                .expect("status Disabled=true + SuccessfulExit")
                .enabled
        );
        assert!(
            Autostart::status("dev.nsh.dis-false".to_owned(), granted.clone())
                .expect("status Disabled=false + RunAtLoad")
                .enabled
        );
        assert!(
            Autostart::status("dev.nsh.dis-nested".to_owned(), granted)
                .expect("status nested Disabled ignored")
                .enabled
        );
        return;
    }

    let home_dir = tempfile::tempdir().expect("home tempdir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("macos_e2e_status_reflects_keep_alive_and_run_at_load")
        .env(CHILD_ENV, home_dir.path())
        .env("HOME", home_dir.path())
        .output()
        .expect("spawn macos keepalive subprocess");
    assert!(
        output.status.success(),
        "macos keepalive subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn unix_fifo_entry_returns_error_without_blocking() {
    use std::time::{Duration, Instant};

    const CHILD_ENV: &str = "NSH_AUTOSTART_FIFO_CHILD";
    if let Some(root_os) = std::env::var_os(CHILD_ENV) {
        let root = PathBuf::from(root_os);
        let xdg_root = root.join("xdg");
        let agents_dir = root.join("Library").join("LaunchAgents");

        let xdg_store = AutostartStore::with_xdg_config_home(&xdg_root);
        let xdg_err = xdg_store
            .read_entry("dev.nsh.fifo")
            .expect_err("FIFO desktop entry must fail without blocking");
        assert_eq!(xdg_err.code(), "EINVAL");

        // Regular desktop file in the same directory still reads normally.
        xdg_store
            .enable("dev.nsh.regular", "Regular", "/usr/bin/true", &[], false, None)
            .expect("enable regular xdg");
        assert!(
            xdg_store
                .read_entry("dev.nsh.regular")
                .expect("read regular xdg")
                .is_some()
        );

        let mac_store = LaunchAgentStore::with_dir(&agents_dir);
        let mac_err = mac_store
            .read_entry("dev.nsh.fifo")
            .expect_err("FIFO plist entry must fail without blocking");
        assert_eq!(mac_err.code(), "EINVAL");

        // Regular plist file in the same directory still reads normally.
        mac_store
            .enable("dev.nsh.regular", "/usr/bin/true", &[], false)
            .expect("enable regular plist");
        assert!(
            mac_store
                .read_entry("dev.nsh.regular")
                .expect("read regular plist")
                .is_some()
        );

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let granted = make_system(true);
            let status_err = Autostart::status("dev.nsh.fifo".to_owned(), granted)
                .expect_err("Autostart::status on FIFO must fail without blocking");
            assert_eq!(status_err.code(), Some("EINVAL"));
        }
        return;
    }

    let root = tempfile::tempdir().expect("fifo tempdir");
    let xdg_autostart = root.path().join("xdg").join("autostart");
    let agents_dir = root.path().join("Library").join("LaunchAgents");
    std::fs::create_dir_all(&xdg_autostart).expect("create xdg autostart dir");
    std::fs::create_dir_all(&agents_dir).expect("create agents dir");

    let xdg_fifo = xdg_autostart.join("dev.nsh.fifo.desktop");
    let mac_fifo = agents_dir.join("dev.nsh.fifo.plist");
    for fifo in [&xdg_fifo, &mac_fifo] {
        let status = std::process::Command::new("mkfifo")
            .arg(fifo)
            .status()
            .expect("run mkfifo");
        assert!(status.success(), "mkfifo failed for {}", fifo.display());
    }

    let exe = std::env::current_exe().expect("current test binary");
    let mut child = std::process::Command::new(exe)
        .arg("--exact")
        .arg("unix_fifo_entry_returns_error_without_blocking")
        .env(CHILD_ENV, root.path())
        .env("XDG_CONFIG_HOME", root.path().join("xdg"))
        .env("HOME", root.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn fifo test subprocess");

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait fifo child") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("FIFO read blocked past 5s timeout");
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    let output = child.wait_with_output().expect("collect fifo child output");
    assert!(
        status.success(),
        "fifo subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn invalid_utf8_entry_content_returns_einval_js_error() {
    const CHILD_ENV: &str = "NSH_AUTOSTART_BAD_UTF8_CONTENT_CHILD";
    if let Some(root_os) = std::env::var_os(CHILD_ENV) {
        let root = PathBuf::from(root_os);
        #[cfg(target_os = "linux")]
        {
            let xdg_path = AutostartStore::with_xdg_config_home(root.join("xdg"))
                .entry_path("dev.nsh.badutf8-js")
                .expect("xdg path");
            atomic_write(&xdg_path, b"[Desktop Entry]\nName=\xff\n").expect("write bad desktop");
        }
        #[cfg(target_os = "macos")]
        {
            let mac_path = LaunchAgentStore::with_dir(root.join("Library").join("LaunchAgents"))
                .entry_path("dev.nsh.badutf8-js")
                .expect("mac path");
            atomic_write(&mac_path, b"<plist>\xff</plist>").expect("write bad plist");
        }

        let granted = make_system(true);
        let err = Autostart::status("dev.nsh.badutf8-js".to_owned(), granted)
            .expect_err("invalid UTF-8 file must return EINVAL JsError");
        assert_eq!(err.code(), Some("EINVAL"));
        return;
    }

    let root = tempfile::tempdir().expect("tempdir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("invalid_utf8_entry_content_returns_einval_js_error")
        .env(CHILD_ENV, root.path())
        .env("XDG_CONFIG_HOME", root.path().join("xdg"))
        .env("HOME", root.path())
        .output()
        .expect("spawn bad utf8 content subprocess");
    assert!(
        output.status.success(),
        "bad utf8 content subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn xdg_autostart_conditions_try_exec_only_show_in_and_not_show_in() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD_ENV: &str = "NSH_AUTOSTART_CONDITIONS_CHILD";
    if let Some(root_os) = std::env::var_os(CHILD_ENV) {
        let root = PathBuf::from(root_os);
        let granted = make_system(true);

        // Non-existent TryExec in user entry reports disabled and does NOT fall back to enabled system entry.
        let missing_try =
            Autostart::status("dev.nsh.try-missing".to_owned(), granted.clone()).expect("status try-missing");
        assert!(!missing_try.enabled);
        assert!(
            !Autostart::is_enabled("dev.nsh.try-missing".to_owned(), granted.clone())
                .expect("is_enabled try-missing")
        );
        assert!(
            PathBuf::from(missing_try.entry_path.expect("user entry path"))
                .starts_with(root.join("user-xdg"))
        );

        // Existing but non-executable TryExec reports disabled.
        assert!(
            !Autostart::is_enabled("dev.nsh.try-nonexec".to_owned(), granted.clone())
                .expect("is_enabled try-nonexec")
        );

        // Existing executable TryExec (absolute path and PATH-resolved name) reports enabled.
        assert!(
            Autostart::is_enabled("dev.nsh.try-abs-exec".to_owned(), granted.clone())
                .expect("is_enabled try-abs-exec")
        );
        assert!(
            Autostart::is_enabled("dev.nsh.try-path-exec".to_owned(), granted.clone())
                .expect("is_enabled try-path-exec")
        );

        // OnlyShowIn / NotShowIn evaluated against XDG_CURRENT_DESKTOP=ubuntu:GNOME.
        assert!(
            Autostart::is_enabled("dev.nsh.only-match".to_owned(), granted.clone())
                .expect("OnlyShowIn=GNOME matches ubuntu:GNOME")
        );
        assert!(
            !Autostart::is_enabled("dev.nsh.only-miss".to_owned(), granted.clone())
                .expect("OnlyShowIn=KDE does not match ubuntu:GNOME")
        );
        assert!(
            !Autostart::is_enabled("dev.nsh.not-match".to_owned(), granted.clone())
                .expect("NotShowIn=GNOME excludes ubuntu:GNOME")
        );
        assert!(
            Autostart::is_enabled("dev.nsh.not-miss".to_owned(), granted)
                .expect("NotShowIn=XFCE allows ubuntu:GNOME")
        );
        return;
    }

    let root = tempfile::tempdir().expect("conditions tempdir");
    let user_xdg = root.path().join("user-xdg");
    let sys_xdg = root.path().join("sys-xdg");
    let bin_dir = root.path().join("bin");
    std::fs::create_dir_all(user_xdg.join("autostart")).expect("user autostart");
    std::fs::create_dir_all(sys_xdg.join("autostart")).expect("sys autostart");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");

    let non_exec_file = bin_dir.join("non-exec-helper");
    std::fs::write(&non_exec_file, b"not executable\n").expect("write non-exec");
    std::fs::set_permissions(&non_exec_file, std::fs::Permissions::from_mode(0o644)).expect("chmod 0644");

    let exec_file = bin_dir.join("exec-helper");
    std::fs::write(&exec_file, b"#!/bin/sh\nexit 0\n").expect("write exec");
    std::fs::set_permissions(&exec_file, std::fs::Permissions::from_mode(0o755)).expect("chmod 0755");

    let write_desktop = |dir: &std::path::Path, id: &str, extra: &str| {
        let content = format!("[Desktop Entry]\nType=Application\nName={id}\nExec=/bin/sh\n{extra}");
        std::fs::write(dir.join("autostart").join(format!("{id}.desktop")), content).expect("write desktop");
    };

    // System entry is enabled, but user entry has nonexistent TryExec -> must stay disabled without fallback.
    write_desktop(&sys_xdg, "dev.nsh.try-missing", "");
    write_desktop(&user_xdg, "dev.nsh.try-missing", "TryExec=/nonexistent/nsh-autostart-helper\n");
    write_desktop(
        &sys_xdg,
        "dev.nsh.try-nonexec",
        &format!("TryExec={}\n", non_exec_file.display()),
    );
    write_desktop(&sys_xdg, "dev.nsh.try-abs-exec", &format!("TryExec={}\n", exec_file.display()));
    write_desktop(&sys_xdg, "dev.nsh.try-path-exec", "TryExec=exec-helper\n");
    write_desktop(&sys_xdg, "dev.nsh.only-match", "OnlyShowIn=KDE;GNOME;\n");
    write_desktop(&sys_xdg, "dev.nsh.only-miss", "OnlyShowIn=KDE;XFCE;\n");
    write_desktop(&sys_xdg, "dev.nsh.not-match", "NotShowIn=XFCE;GNOME;\n");
    write_desktop(&sys_xdg, "dev.nsh.not-miss", "NotShowIn=XFCE;MATE;\n");

    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("xdg_autostart_conditions_try_exec_only_show_in_and_not_show_in")
        .env(CHILD_ENV, root.path())
        .env("XDG_CONFIG_HOME", &user_xdg)
        .env("XDG_CONFIG_DIRS", &sys_xdg)
        .env("PATH", &bin_dir)
        .env("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")
        .output()
        .expect("spawn conditions subprocess");
    assert!(
        output.status.success(),
        "conditions subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn xdg_try_exec_checks_real_user_exec_permissions_not_other_bits() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD_ENV: &str = "NSH_AUTOSTART_TRYEXEC_PERM_CHILD";
    if let Some(root_os) = std::env::var_os(CHILD_ENV) {
        let root = PathBuf::from(root_os);
        let script = root.join("bin").join("perm-helper");
        let granted = make_system(true);

        let is_root = rustix::process::geteuid().is_root();

        // 0601: owner has rw- (no x), other has --x. Non-root owner cannot execute it;
        // root with CAP_DAC_OVERRIDE can execute any file with at least one execute bit.
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o601)).expect("chmod 0601");
        let expected_0601 = if is_root {
            std::process::Command::new(&script).status().is_ok()
        } else {
            false
        };
        assert_eq!(
            Autostart::status("dev.nsh.perm-abs".to_owned(), granted.clone())
                .expect("status 0601 abs")
                .enabled,
            expected_0601
        );
        assert_eq!(
            Autostart::status("dev.nsh.perm-path".to_owned(), granted.clone())
                .expect("status 0601 path")
                .enabled,
            expected_0601
        );

        // 0700: owner has rwx; executable by current user.
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
        assert!(
            Autostart::status("dev.nsh.perm-abs".to_owned(), granted.clone())
                .expect("status 0700 abs")
                .enabled
        );
        assert!(
            Autostart::status("dev.nsh.perm-path".to_owned(), granted.clone())
                .expect("status 0700 path")
                .enabled
        );

        // 0644: not executable.
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).expect("chmod 0644");
        assert!(
            !Autostart::status("dev.nsh.perm-abs".to_owned(), granted.clone())
                .expect("status 0644 abs")
                .enabled
        );
        assert!(
            !Autostart::status("dev.nsh.perm-path".to_owned(), granted)
                .expect("status 0644 path")
                .enabled
        );
        return;
    }

    let root = tempfile::tempdir().expect("perm tempdir");
    let xdg = root.path().join("xdg");
    let bin = root.path().join("bin");
    std::fs::create_dir_all(xdg.join("autostart")).expect("create autostart dir");
    std::fs::create_dir_all(&bin).expect("create bin dir");

    let script = bin.join("perm-helper");
    std::fs::write(&script, b"#!/bin/sh\nexit 0\n").expect("write script");

    std::fs::write(
        xdg.join("autostart").join("dev.nsh.perm-abs.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=PermAbs\nExec=/bin/sh\nTryExec={}\n",
            script.display()
        ),
    )
    .expect("write perm-abs desktop");
    std::fs::write(
        xdg.join("autostart").join("dev.nsh.perm-path.desktop"),
        "[Desktop Entry]\nType=Application\nName=PermPath\nExec=/bin/sh\nTryExec=perm-helper\n",
    )
    .expect("write perm-path desktop");

    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("xdg_try_exec_checks_real_user_exec_permissions_not_other_bits")
        .env(CHILD_ENV, root.path())
        .env("XDG_CONFIG_HOME", &xdg)
        .env("PATH", &bin)
        .output()
        .expect("spawn perm subprocess");
    assert!(
        output.status.success(),
        "perm subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn xdg_whitespace_after_equals_and_empty_only_show_in() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD_ENV: &str = "NSH_AUTOSTART_EQ_WS_CHILD";
    if std::env::var_os(CHILD_ENV).is_some() {
        let granted = make_system(true);

        // Spaces after `=` must be ignored before unescaping.
        assert!(
            Autostart::status("dev.nsh.ws-only".to_owned(), granted.clone())
                .expect("status OnlyShowIn = GNOME;")
                .enabled
        );
        assert!(
            !Autostart::status("dev.nsh.ws-not".to_owned(), granted.clone())
                .expect("status NotShowIn = GNOME;")
                .enabled
        );
        assert!(
            Autostart::status("dev.nsh.ws-try".to_owned(), granted.clone())
                .expect("status TryExec = <exe>")
                .enabled
        );

        // Omitted OnlyShowIn -> true; explicit empty OnlyShowIn= -> false; matching OnlyShowIn=GNOME; -> true.
        assert!(
            Autostart::status("dev.nsh.osi-omitted".to_owned(), granted.clone())
                .expect("status omitted OnlyShowIn")
                .enabled
        );
        assert!(
            !Autostart::status("dev.nsh.osi-empty".to_owned(), granted.clone())
                .expect("status empty OnlyShowIn=")
                .enabled
        );
        assert!(
            Autostart::status("dev.nsh.osi-gnome".to_owned(), granted.clone())
                .expect("status OnlyShowIn=GNOME;")
                .enabled
        );
        assert!(
            Autostart::status("dev.nsh.nsi-empty".to_owned(), granted)
                .expect("status empty NotShowIn=")
                .enabled
        );
        return;
    }

    // Explicit `\s` / `\t` escapes after `=` remain preserved.
    let escaped_name = parse_desktop_entry(
        "[Desktop Entry]\nType=Application\nName=\\sApp\nComment = \\tNote  \nExec=/usr/bin/true\n",
    )
    .expect("parse escaped leading whitespace");
    assert_eq!(escaped_name.name, " App");
    assert_eq!(escaped_name.comment.as_deref(), Some("\tNote  "));

    let root = tempfile::tempdir().expect("ws tempdir");
    let xdg = root.path().join("xdg");
    let autostart = xdg.join("autostart");
    std::fs::create_dir_all(&autostart).expect("create autostart dir");

    let exe_file = root.path().join("ok-exec");
    std::fs::write(&exe_file, b"#!/bin/sh\nexit 0\n").expect("write ok-exec");
    std::fs::set_permissions(&exe_file, std::fs::Permissions::from_mode(0o755)).expect("chmod 0755");

    let write_entry = |id: &str, extra: &str| {
        std::fs::write(
            autostart.join(format!("{id}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={id}\nExec=/bin/sh\n{extra}"),
        )
        .expect("write desktop entry");
    };

    write_entry("dev.nsh.ws-only", "OnlyShowIn = GNOME;\n");
    write_entry("dev.nsh.ws-not", "NotShowIn = GNOME;\n");
    write_entry("dev.nsh.ws-try", &format!("TryExec = {}\n", exe_file.display()));
    write_entry("dev.nsh.osi-omitted", "");
    write_entry("dev.nsh.osi-empty", "OnlyShowIn=\n");
    write_entry("dev.nsh.osi-gnome", "OnlyShowIn=GNOME;\n");
    write_entry("dev.nsh.nsi-empty", "NotShowIn=\n");

    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("xdg_whitespace_after_equals_and_empty_only_show_in")
        .env(CHILD_ENV, "1")
        .env("XDG_CONFIG_HOME", &xdg)
        .env("XDG_CURRENT_DESKTOP", "GNOME")
        .output()
        .expect("spawn ws subprocess");
    assert!(
        output.status.success(),
        "ws subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn xdg_try_exec_empty_path_components_search_current_working_directory() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD_ENV: &str = "NSH_AUTOSTART_EMPTY_PATH_CHILD";
    if let Some(expected_os) = std::env::var_os(CHILD_ENV) {
        let expected = expected_os == "true";
        let granted = make_system(true);
        let actual = Autostart::is_enabled("dev.nsh.local-try".to_owned(), granted).expect("is_enabled");
        assert_eq!(actual, expected, "unexpected TryExec PATH lookup result");
        return;
    }

    let root = tempfile::tempdir().expect("empty path tempdir");
    let cwd = root.path().join("cwd");
    let xdg = root.path().join("xdg");
    let empty_bin = root.path().join("empty-bin");
    std::fs::create_dir_all(&cwd).expect("create cwd");
    std::fs::create_dir_all(xdg.join("autostart")).expect("create autostart");
    std::fs::create_dir_all(&empty_bin).expect("create empty-bin");

    let helper_name = format!("nsh-local-helper-{}", std::process::id());
    let helper_path = cwd.join(&helper_name);
    std::fs::write(&helper_path, b"#!/bin/sh\nexit 0\n").expect("write local helper");
    std::fs::set_permissions(&helper_path, std::fs::Permissions::from_mode(0o755)).expect("chmod 0755");

    std::fs::write(
        xdg.join("autostart").join("dev.nsh.local-try.desktop"),
        format!("[Desktop Entry]\nType=Application\nName=LocalTry\nExec=/bin/sh\nTryExec={helper_name}\n"),
    )
    .expect("write desktop entry");

    let bin_str = empty_bin.to_str().expect("utf8 bin path");
    let exe = std::env::current_exe().expect("current test binary");
    for (path_val, expected) in [
        (String::new(), "true"),
        (":".to_owned(), "true"),
        (format!(":{bin_str}"), "true"),
        (format!("{bin_str}:"), "true"),
        (bin_str.to_owned(), "false"),
    ] {
        let output = std::process::Command::new(&exe)
            .current_dir(&cwd)
            .arg("--exact")
            .arg("xdg_try_exec_empty_path_components_search_current_working_directory")
            .env(CHILD_ENV, expected)
            .env("XDG_CONFIG_HOME", &xdg)
            .env("PATH", &path_val)
            .output()
            .expect("spawn empty PATH subprocess");
        assert!(
            output.status.success(),
            "empty PATH subprocess failed for PATH={path_val}:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Removing execute permission makes PATH="" and PATH=":" report false.
    std::fs::set_permissions(&helper_path, std::fs::Permissions::from_mode(0o644)).expect("chmod 0644");
    for path_val in ["", ":"] {
        let output = std::process::Command::new(&exe)
            .current_dir(&cwd)
            .arg("--exact")
            .arg("xdg_try_exec_empty_path_components_search_current_working_directory")
            .env(CHILD_ENV, "false")
            .env("XDG_CONFIG_HOME", &xdg)
            .env("PATH", path_val)
            .output()
            .expect("spawn non-exec empty PATH subprocess");
        assert!(
            output.status.success(),
            "non-exec empty PATH subprocess failed for PATH={path_val}:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_resolve_executable_survives_atomic_binary_replacement_and_rejects_deleted_default() {
    use std::os::unix::fs::PermissionsExt;

    const MODE_ENV: &str = "NSH_AUTOSTART_REPLACE_MODE";
    const APP_BIN_ENV: &str = "NSH_AUTOSTART_APP_BIN";
    const NEW_BIN_ENV: &str = "NSH_AUTOSTART_NEW_BIN";

    if let Some(mode_os) = std::env::var_os(MODE_ENV) {
        let app_bin = PathBuf::from(std::env::var_os(APP_BIN_ENV).expect("APP_BIN_ENV"));
        let granted = make_system(true);
        let cfg = AutostartConfig {
            id: "dev.nsh.replaced-bin".to_owned(),
            name: "ReplacedBin".to_owned(),
            executable: None,
            args: None,
            hidden: Some(false),
            comment: None,
        };

        if mode_os == "remembered" {
            // Remember path before atomic replacement on disk.
            nsh_core::restart::remember_program();
            let new_bin = PathBuf::from(std::env::var_os(NEW_BIN_ENV).expect("NEW_BIN_ENV"));
            std::fs::rename(&new_bin, &app_bin).expect("atomically replace running binary");

            let status = Autostart::enable(cfg.clone(), granted).expect("enable after remember + replace");
            assert!(status.enabled);
            let desktop_path = PathBuf::from(status.entry_path.expect("entry_path"));
            let raw = std::fs::read_to_string(&desktop_path).expect("read .desktop");
            let parsed = parse_desktop_entry(&raw).expect("parse .desktop");
            assert_eq!(PathBuf::from(&parsed.exec_args[0]), app_bin);
            assert!(
                !parsed.exec_args[0].contains("(deleted)"),
                "Exec must not contain Linux deleted suffix: {}",
                parsed.exec_args[0]
            );

            // Actually execute the registered Exec path to verify it launches the replacement.
            let run = std::process::Command::new(&parsed.exec_args[0])
                .output()
                .expect("execute replaced binary");
            assert!(run.status.success());
            assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "replaced-ok");
        } else if mode_os == "deleted" {
            // Without remember_program, removing the binary causes /proc/self/exe to point at
            // `<path> (deleted)`, which does not exist and must be rejected before writing.
            std::fs::remove_file(&app_bin).expect("remove running binary");
            let err = Autostart::enable(cfg, granted).expect_err("deleted default executable must fail");
            assert_eq!(err.code(), Some("ENOENT"));
        } else if mode_os == "eacces" {
            struct RestoreDir(PathBuf);
            impl Drop for RestoreDir {
                fn drop(&mut self) {
                    let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
                }
            }
            nsh_core::restart::remember_program();
            let parent = app_bin.parent().expect("parent").to_path_buf();
            let _restore = RestoreDir(parent.clone());
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");

            if !rustix::process::geteuid().is_root() {
                let err = Autostart::enable(cfg.clone(), granted.clone())
                    .expect_err("EACCES on remembered executable must not collapse to ENOENT");
                assert_eq!(err.code(), Some("EACCES"));
            }

            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).expect("chmod 700");
            let status = Autostart::enable(cfg, granted).expect("enable after restoring parent dir perm");
            assert!(status.enabled);
        } else if mode_os == "replaced-dir" {
            nsh_core::restart::remember_program();
            let initial = Autostart::enable(cfg.clone(), granted.clone()).expect("initial enable");
            let desktop_path = PathBuf::from(initial.entry_path.expect("entry_path"));
            let before = std::fs::read(&desktop_path).expect("read initial desktop");

            std::fs::remove_file(&app_bin).expect("remove binary");
            std::fs::create_dir(&app_bin).expect("replace binary with directory");

            let err = Autostart::enable(cfg, granted).expect_err("directory executable must fail");
            assert_eq!(err.code(), Some("EINVAL"));
            assert_eq!(std::fs::read(&desktop_path).expect("existing preserved"), before);
        } else if mode_os == "replaced-nonexec" {
            nsh_core::restart::remember_program();
            let initial = Autostart::enable(cfg.clone(), granted.clone()).expect("initial enable");
            let desktop_path = PathBuf::from(initial.entry_path.expect("entry_path"));
            let before = std::fs::read(&desktop_path).expect("read initial desktop");

            let new_bin = PathBuf::from(std::env::var_os(NEW_BIN_ENV).expect("NEW_BIN_ENV"));
            std::fs::rename(&new_bin, &app_bin).expect("replace binary with 0644 file");

            let err = Autostart::enable(cfg, granted).expect_err("non-executable 0644 file must fail");
            assert_eq!(err.code(), Some("EACCES"));
            assert_eq!(std::fs::read(&desktop_path).expect("existing preserved"), before);
        } else {
            panic!("unknown mode: {mode_os:?}");
        }
        return;
    }

    let test_exe = std::env::current_exe().expect("current test binary");

    // Case 1: remember_program() + atomic rename replacement succeeds and launches replacement.
    {
        let root = tempfile::tempdir().expect("replace tempdir");
        let app_bin = root.path().join("app-bin");
        let new_bin = root.path().join("app-bin.new");
        let xdg = root.path().join("xdg");
        std::fs::copy(&test_exe, &app_bin).expect("copy test binary");
        std::fs::write(&new_bin, b"#!/bin/sh\necho replaced-ok\n").expect("write replacement script");
        std::fs::set_permissions(&new_bin, std::fs::Permissions::from_mode(0o755)).expect("chmod 755");

        let mut cmd = std::process::Command::new(&app_bin);
        cmd.arg("--exact")
            .arg("linux_resolve_executable_survives_atomic_binary_replacement_and_rejects_deleted_default")
            .env(MODE_ENV, "remembered")
            .env(APP_BIN_ENV, &app_bin)
            .env(NEW_BIN_ENV, &new_bin)
            .env("XDG_CONFIG_HOME", &xdg);
        let output = run_command_retry_etxtbsy(&mut cmd);
        assert!(
            output.status.success(),
            "remembered replacement subprocess failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Case 2: unremembered deleted binary fails with ENOENT and writes no .desktop file.
    {
        let root = tempfile::tempdir().expect("deleted tempdir");
        let app_bin = root.path().join("app-bin");
        let xdg = root.path().join("xdg");
        std::fs::copy(&test_exe, &app_bin).expect("copy test binary");

        let mut cmd = std::process::Command::new(&app_bin);
        cmd.arg("--exact")
            .arg("linux_resolve_executable_survives_atomic_binary_replacement_and_rejects_deleted_default")
            .env(MODE_ENV, "deleted")
            .env(APP_BIN_ENV, &app_bin)
            .env("XDG_CONFIG_HOME", &xdg);
        let output = run_command_retry_etxtbsy(&mut cmd);
        assert!(
            output.status.success(),
            "deleted binary subprocess failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !xdg.join("autostart")
                .join("dev.nsh.replaced-bin.desktop")
                .exists()
        );
    }

    // Case 3: EACCES on remembered executable's parent dir preserves EACCES (not ENOENT).
    {
        let root = tempfile::tempdir().expect("eacces tempdir");
        let locked = root.path().join("locked");
        std::fs::create_dir_all(&locked).expect("create locked dir");
        let app_bin = locked.join("app-bin");
        let xdg = root.path().join("xdg");
        std::fs::copy(&test_exe, &app_bin).expect("copy test binary");

        let mut cmd = std::process::Command::new(&app_bin);
        cmd.arg("--exact")
            .arg("linux_resolve_executable_survives_atomic_binary_replacement_and_rejects_deleted_default")
            .env(MODE_ENV, "eacces")
            .env(APP_BIN_ENV, &app_bin)
            .env("XDG_CONFIG_HOME", &xdg);
        let output = run_command_retry_etxtbsy(&mut cmd);
        assert!(
            output.status.success(),
            "eacces subprocess failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Case 4: remembered executable replaced by a directory fails with EINVAL without overwriting.
    {
        let root = tempfile::tempdir().expect("dir-replace tempdir");
        let app_bin = root.path().join("app-bin");
        let xdg = root.path().join("xdg");
        std::fs::copy(&test_exe, &app_bin).expect("copy test binary");

        let mut cmd = std::process::Command::new(&app_bin);
        cmd.arg("--exact")
            .arg("linux_resolve_executable_survives_atomic_binary_replacement_and_rejects_deleted_default")
            .env(MODE_ENV, "replaced-dir")
            .env(APP_BIN_ENV, &app_bin)
            .env("XDG_CONFIG_HOME", &xdg);
        let output = run_command_retry_etxtbsy(&mut cmd);
        assert!(
            output.status.success(),
            "replaced-dir subprocess failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Case 5: remembered executable replaced by a 0644 non-executable file fails with EACCES.
    {
        let root = tempfile::tempdir().expect("nonexec-replace tempdir");
        let app_bin = root.path().join("app-bin");
        let new_bin = root.path().join("app-bin.nonexec");
        let xdg = root.path().join("xdg");
        std::fs::copy(&test_exe, &app_bin).expect("copy test binary");
        std::fs::write(&new_bin, b"#!/bin/sh\necho nonexec\n").expect("write nonexec file");
        std::fs::set_permissions(&new_bin, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");

        let mut cmd = std::process::Command::new(&app_bin);
        cmd.arg("--exact")
            .arg("linux_resolve_executable_survives_atomic_binary_replacement_and_rejects_deleted_default")
            .env(MODE_ENV, "replaced-nonexec")
            .env(APP_BIN_ENV, &app_bin)
            .env(NEW_BIN_ENV, &new_bin)
            .env("XDG_CONFIG_HOME", &xdg);
        let output = run_command_retry_etxtbsy(&mut cmd);
        assert!(
            output.status.success(),
            "replaced-nonexec subprocess failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_snap_sandbox_and_missing_home_with_absolute_xdg_behavior() {
    const MODE_ENV: &str = "NSH_AUTOSTART_SNAP_AND_XDG_MODE";

    if let Some(mode_os) = std::env::var_os(MODE_ENV) {
        let granted = make_system(true);
        let cfg = AutostartConfig {
            id: "dev.nsh.env-check".to_owned(),
            name: "EnvCheck".to_owned(),
            executable: Some("/bin/sh".to_owned()),
            args: None,
            hidden: Some(false),
            comment: None,
        };
        if mode_os == "inside-snap" {
            assert!(!Autostart::available(granted.clone()).expect("available inside snap"));
            let err = Autostart::enable(cfg, granted).expect_err("enable inside snap must fail");
            assert_eq!(err.code(), Some(codes::UNAVAILABLE));
        } else if mode_os == "inherited-snap-outside" {
            assert!(Autostart::available(granted.clone()).expect("available with inherited SNAP"));
            let status = Autostart::enable(cfg.clone(), granted.clone()).expect("enable outside snap");
            assert!(status.enabled);
            Autostart::disable(cfg.id, granted).expect("cleanup");
        } else if mode_os == "abs-xdg-no-home" {
            assert!(Autostart::available(granted.clone()).expect("available with abs XDG_CONFIG_HOME"));
            let status = Autostart::enable(cfg.clone(), granted.clone()).expect("enable with abs XDG");
            assert!(status.enabled);
            Autostart::disable(cfg.id, granted).expect("cleanup");
        } else {
            panic!("unknown mode: {mode_os:?}");
        }
        return;
    }

    let test_exe = std::env::current_exe().expect("current test binary");

    // Inside Snap: binary located under $SNAP -> unavailable and writes no file.
    {
        let root = tempfile::tempdir().expect("snap tempdir");
        let snap_dir = root.path().join("snap-root");
        let xdg = root.path().join("xdg");
        std::fs::create_dir_all(snap_dir.join("bin")).expect("create snap bin");
        let snap_bin = snap_dir.join("bin").join("app");
        std::fs::copy(&test_exe, &snap_bin).expect("copy test binary into snap dir");

        let mut cmd = std::process::Command::new(&snap_bin);
        cmd.arg("--exact")
            .arg("linux_snap_sandbox_and_missing_home_with_absolute_xdg_behavior")
            .env(MODE_ENV, "inside-snap")
            .env("SNAP", &snap_dir)
            .env("XDG_CONFIG_HOME", &xdg);
        let output = run_command_retry_etxtbsy(&mut cmd);
        assert!(
            output.status.success(),
            "inside-snap subprocess failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!xdg.join("autostart").join("dev.nsh.env-check.desktop").exists());
    }

    // Inherited SNAP env var on a host binary outside $SNAP -> still available and succeeds.
    {
        let root = tempfile::tempdir().expect("inherited snap tempdir");
        let snap_dir = root.path().join("other-snap");
        let xdg = root.path().join("xdg");
        std::fs::create_dir_all(&snap_dir).expect("create snap dir");

        let output = std::process::Command::new(&test_exe)
            .arg("--exact")
            .arg("linux_snap_sandbox_and_missing_home_with_absolute_xdg_behavior")
            .env(MODE_ENV, "inherited-snap-outside")
            .env("SNAP", &snap_dir)
            .env("XDG_CONFIG_HOME", &xdg)
            .output()
            .expect("spawn inherited-snap subprocess");
        assert!(
            output.status.success(),
            "inherited-snap subprocess failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Missing HOME with valid absolute XDG_CONFIG_HOME -> available() returns true and enable succeeds.
    {
        let root = tempfile::tempdir().expect("abs xdg tempdir");
        let xdg = root.path().join("xdg");

        let output = std::process::Command::new(&test_exe)
            .arg("--exact")
            .arg("linux_snap_sandbox_and_missing_home_with_absolute_xdg_behavior")
            .env(MODE_ENV, "abs-xdg-no-home")
            .env_remove("HOME")
            .env("XDG_CONFIG_HOME", &xdg)
            .output()
            .expect("spawn abs-xdg-no-home subprocess");
        assert!(
            output.status.success(),
            "abs-xdg-no-home subprocess failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_appimage_default_executable_persists_after_mount_removal() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    const CHILD_MODE: &str = "NSH_AUTOSTART_TEST_APPIMAGE_MODE";
    const MARKER_ENV: &str = "NSH_AUTOSTART_TEST_APPIMAGE_MARKER";

    if let Some(mode) = std::env::var_os(CHILD_MODE) {
        let sys = make_system(true);
        let mode = mode.to_string_lossy();
        match mode.as_ref() {
            "inside-valid" => {
                let marker = std::env::var(MARKER_ENV).expect("marker env");
                let status = Autostart::enable(
                    AutostartConfig {
                        id: "dev.nsh.appimage-valid".to_owned(),
                        name: "AppImage Valid".to_owned(),
                        executable: None,
                        args: Some(vec![marker]),
                        hidden: None,
                        comment: None,
                    },
                    sys,
                )
                .expect("AppImage enable with persistent APPIMAGE must succeed");
                assert!(status.enabled);
            },
            "inside-missing-appimage" | "inside-relative-appimage" => {
                let err = Autostart::enable(
                    AutostartConfig {
                        id: "dev.nsh.appimage-unavailable".to_owned(),
                        name: "AppImage Unavailable".to_owned(),
                        executable: None,
                        args: None,
                        hidden: None,
                        comment: None,
                    },
                    sys,
                )
                .expect_err("AppImage without absolute APPIMAGE must return UNAVAILABLE");
                assert_eq!(err.code(), Some(codes::UNAVAILABLE));
            },
            "inside-explicit" => {
                let explicit = std::env::var(MARKER_ENV).expect("explicit exe env");
                let status = Autostart::enable(
                    AutostartConfig {
                        id: "dev.nsh.appimage-explicit".to_owned(),
                        name: "AppImage Explicit".to_owned(),
                        executable: Some(explicit),
                        args: None,
                        hidden: None,
                        comment: None,
                    },
                    sys,
                )
                .expect("explicit executable must override AppImage fallback");
                assert!(status.enabled);
            },
            "outside-inherited" => {
                let status = Autostart::enable(
                    AutostartConfig {
                        id: "dev.nsh.appimage-outside".to_owned(),
                        name: "AppImage Outside".to_owned(),
                        executable: None,
                        args: None,
                        hidden: None,
                        comment: None,
                    },
                    sys,
                )
                .expect("process outside APPDIR must use its own binary");
                assert!(status.enabled);
            },
            other => panic!("unexpected mode: {other}"),
        }
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let xdg = dir.path().join("xdg");
    let mount_dir = dir.path().join(".mount_TestAppXXXXXX");
    let mount_bin_dir = mount_dir.join("usr/bin");
    std::fs::create_dir_all(&mount_bin_dir).expect("create mount bin dir");

    // Copy the real test binary inside the simulated ephemeral AppImage mount directory.
    let current_exe = std::env::current_exe().expect("current_exe");
    let mounted_bin = mount_bin_dir.join("test-app-bin");
    std::fs::copy(&current_exe, &mounted_bin).expect("copy test binary into APPDIR");
    std::fs::set_permissions(&mounted_bin, std::fs::Permissions::from_mode(0o755))
        .expect("chmod mounted bin");

    // Create a persistent executable AppImage script outside the mount directory.
    let appimage_path = dir.path().join("PersistentApp.AppImage");
    std::fs::write(&appimage_path, "#!/bin/sh\nprintf 'appimage-ok' > \"$1\"\n")
        .expect("write persistent AppImage script");
    std::fs::set_permissions(&appimage_path, std::fs::Permissions::from_mode(0o755))
        .expect("chmod persistent AppImage");

    let marker_file = dir.path().join("launched.txt");

    // 1. Process inside APPDIR with valid APPIMAGE registers APPIMAGE, surviving unmount.
    let mut cmd = Command::new(&mounted_bin);
    cmd.args([
        "--exact",
        "linux_appimage_default_executable_persists_after_mount_removal",
        "--nocapture",
    ])
    .env(CHILD_MODE, "inside-valid")
    .env(MARKER_ENV, &marker_file)
    .env("XDG_CONFIG_HOME", &xdg)
    .env("XDG_CONFIG_DIRS", dir.path().join("empty-sys"))
    .env("APPDIR", &mount_dir)
    .env("APPIMAGE", &appimage_path)
    .env_remove("SNAP");
    let out = run_command_retry_etxtbsy(&mut cmd);
    assert!(
        out.status.success(),
        "inside-valid failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Process inside APPDIR without APPIMAGE or with relative APPIMAGE -> UNAVAILABLE.
    let mut cmd = Command::new(&mounted_bin);
    cmd.args([
        "--exact",
        "linux_appimage_default_executable_persists_after_mount_removal",
        "--nocapture",
    ])
    .env(CHILD_MODE, "inside-missing-appimage")
    .env("XDG_CONFIG_HOME", &xdg)
    .env("XDG_CONFIG_DIRS", dir.path().join("empty-sys"))
    .env("APPDIR", &mount_dir)
    .env_remove("APPIMAGE")
    .env_remove("SNAP");
    let out = run_command_retry_etxtbsy(&mut cmd);
    assert!(
        out.status.success(),
        "inside-missing-appimage failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let mut cmd = Command::new(&mounted_bin);
    cmd.args([
        "--exact",
        "linux_appimage_default_executable_persists_after_mount_removal",
        "--nocapture",
    ])
    .env(CHILD_MODE, "inside-relative-appimage")
    .env("XDG_CONFIG_HOME", &xdg)
    .env("XDG_CONFIG_DIRS", dir.path().join("empty-sys"))
    .env("APPDIR", &mount_dir)
    .env("APPIMAGE", "relative/PersistentApp.AppImage")
    .env_remove("SNAP");
    let out = run_command_retry_etxtbsy(&mut cmd);
    assert!(
        out.status.success(),
        "inside-relative-appimage failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 3. Explicit executable inside APPDIR still takes priority over APPIMAGE.
    let mut cmd = Command::new(&mounted_bin);
    cmd.args([
        "--exact",
        "linux_appimage_default_executable_persists_after_mount_removal",
        "--nocapture",
    ])
    .env(CHILD_MODE, "inside-explicit")
    .env(MARKER_ENV, "/bin/sh")
    .env("XDG_CONFIG_HOME", &xdg)
    .env("XDG_CONFIG_DIRS", dir.path().join("empty-sys"))
    .env("APPDIR", &mount_dir)
    .env("APPIMAGE", &appimage_path)
    .env_remove("SNAP");
    let out = run_command_retry_etxtbsy(&mut cmd);
    assert!(
        out.status.success(),
        "inside-explicit failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 4. Unmount (delete) APPDIR completely, then execute the generated Exec command!
    std::fs::remove_dir_all(&mount_dir).expect("remove simulated AppImage mount dir");

    let store = AutostartStore::with_xdg_config_home(&xdg);
    let (_, parsed_valid) = store
        .read_entry("dev.nsh.appimage-valid")
        .expect("read valid entry")
        .expect("entry present");
    assert_eq!(parsed_valid.exec_args[0], appimage_path.to_str().expect("utf8"));
    let exec_status = Command::new(&parsed_valid.exec_args[0])
        .args(&parsed_valid.exec_args[1..])
        .status()
        .expect("execute persisted AppImage Exec");
    assert!(exec_status.success());
    assert_eq!(std::fs::read_to_string(&marker_file).expect("read marker"), "appimage-ok");

    let (_, parsed_explicit) = store
        .read_entry("dev.nsh.appimage-explicit")
        .expect("read explicit entry")
        .expect("entry present");
    assert_eq!(parsed_explicit.exec_args, vec!["/bin/sh".to_owned()]);

    // 5. Normal binary outside APPDIR that inherited APPDIR + APPIMAGE keeps its own path.
    let out = Command::new(&current_exe)
        .args([
            "--exact",
            "linux_appimage_default_executable_persists_after_mount_removal",
            "--nocapture",
        ])
        .env(CHILD_MODE, "outside-inherited")
        .env("XDG_CONFIG_HOME", &xdg)
        .env("XDG_CONFIG_DIRS", dir.path().join("empty-sys"))
        .env("APPDIR", &mount_dir)
        .env("APPIMAGE", &appimage_path)
        .env_remove("SNAP")
        .output()
        .expect("spawn outside-inherited child");
    assert!(
        out.status.success(),
        "outside-inherited failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let (_, parsed_outside) = store
        .read_entry("dev.nsh.appimage-outside")
        .expect("read outside entry")
        .expect("entry present");
    assert_eq!(parsed_outside.exec_args[0], current_exe.to_str().expect("utf8"));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_xdg_systemd_skip_matches_real_systemd_generator_and_non_systemd_session() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use nsh_autostart::{find_systemd_xdg_autostart_generator, is_systemd_xdg_autostart_active};

    const CHILD_MODE: &str = "NSH_AUTOSTART_TEST_SYSTEMD_SKIP_MODE";

    if let Some(mode) = std::env::var_os(CHILD_MODE) {
        let sys = make_system(true);
        let expect_non_systemd = mode == "non-systemd";
        let st_true = Autostart::status("dev.nsh.skip-true".to_owned(), sys.clone()).expect("status true");
        let st_false = Autostart::status("dev.nsh.skip-false".to_owned(), sys.clone()).expect("status false");
        let st_default =
            Autostart::status("dev.nsh.skip-default".to_owned(), sys.clone()).expect("status default");
        let st_dbus_no_exec =
            Autostart::status("dev.nsh.dbus-no-exec".to_owned(), sys.clone()).expect("status dbus no exec");
        let st_dbus_exec =
            Autostart::status("dev.nsh.dbus-with-exec".to_owned(), sys).expect("status dbus with exec");
        assert_eq!(st_true.enabled, expect_non_systemd);
        assert!(st_false.enabled);
        assert!(st_default.enabled);
        assert_eq!(st_dbus_no_exec.enabled, expect_non_systemd);
        assert!(st_dbus_exec.enabled);
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let xdg = dir.path().join("xdg");
    let empty_sys = dir.path().join("empty-sys");
    std::fs::create_dir_all(&empty_sys).expect("create empty sys");

    let exe_script = dir.path().join("noop-app");
    std::fs::write(&exe_script, "#!/bin/sh\nexit 0\n").expect("write script");
    std::fs::set_permissions(&exe_script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let exe_str = exe_script.to_str().expect("utf8");

    let store = AutostartStore::with_xdg_config_home(&xdg);
    let entries = [
        (
            "dev.nsh.skip-true",
            format!(
                "[Desktop Entry]\nType=Application\nName=Skip True\nExec={exe_str}\nX-GNOME-Autostart-enabled=true\nX-systemd-skip=true\n"
            ),
        ),
        (
            "dev.nsh.skip-false",
            format!(
                "[Desktop Entry]\nType=Application\nName=Skip False\nExec={exe_str}\nX-GNOME-Autostart-enabled=true\nX-systemd-skip=false\n"
            ),
        ),
        (
            "dev.nsh.skip-default",
            format!(
                "[Desktop Entry]\nType=Application\nName=Skip Default\nExec={exe_str}\nX-GNOME-Autostart-enabled=true\n"
            ),
        ),
        (
            "dev.nsh.dbus-no-exec",
            "[Desktop Entry]\nType=Application\nName=DBus No Exec\nDBusActivatable=true\nX-GNOME-Autostart-enabled=true\n"
                .to_owned(),
        ),
        (
            "dev.nsh.dbus-with-exec",
            format!(
                "[Desktop Entry]\nType=Application\nName=DBus With Exec\nDBusActivatable=true\nExec={exe_str}\nX-GNOME-Autostart-enabled=true\n"
            ),
        ),
    ];
    for (id, content) in entries {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, content.as_bytes()).expect("write entry");
    }

    let current_exe = std::env::current_exe().expect("current_exe");

    // 1. Non-systemd runtime dir (even with a bare generator.late subdir and no active target):
    // X-systemd-skip=true and DBusActivatable=true (no Exec) must still report enabled.
    let plain_runtime = dir.path().join("non-systemd-runtime");
    std::fs::create_dir_all(plain_runtime.join("systemd/generator.late")).expect("create runtime");
    let out = Command::new(&current_exe)
        .args([
            "--exact",
            "linux_xdg_systemd_skip_matches_real_systemd_generator_and_non_systemd_session",
            "--nocapture",
        ])
        .env(CHILD_MODE, "non-systemd")
        .env("XDG_CONFIG_HOME", &xdg)
        .env("XDG_CONFIG_DIRS", &empty_sys)
        .env("XDG_RUNTIME_DIR", &plain_runtime)
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("XDG_CURRENT_DESKTOP")
        .env_remove("SNAP")
        .output()
        .expect("spawn non-systemd child");
    assert!(
        out.status.success(),
        "non-systemd child failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. When systemd-xdg-autostart-generator is available on the host, run the REAL generator and
    // verify generated units match our evaluation rules 1-for-1 (and when the host session has an
    // active xdg-desktop-autostart.target, verify Autostart::status() matches it directly).
    if let Some(generator) = find_systemd_xdg_autostart_generator() {
        let gen_out = dir.path().join("gen-out");
        std::fs::create_dir_all(&gen_out).expect("create gen-out");
        let gen_status = Command::new(&generator)
            .args([&gen_out, &gen_out, &gen_out])
            .env("XDG_CONFIG_HOME", &xdg)
            .env("XDG_CONFIG_DIRS", &empty_sys)
            .env_remove("XDG_CURRENT_DESKTOP")
            .output()
            .expect("run systemd-xdg-autostart-generator");
        assert!(
            gen_status.status.success(),
            "systemd-xdg-autostart-generator failed: stderr={}",
            String::from_utf8_lossy(&gen_status.stderr)
        );

        let generated_files: Vec<String> = std::fs::read_dir(&gen_out)
            .expect("read gen_out")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        let has_unit_for = |needle: &str| {
            generated_files
                .iter()
                .any(|name| name.contains(needle) && name.ends_with("@autostart.service"))
        };
        assert!(
            !has_unit_for("skip\\x2dtrue"),
            "generator must skip X-systemd-skip=true: {generated_files:?}"
        );
        assert!(
            has_unit_for("skip\\x2dfalse"),
            "generator must emit X-systemd-skip=false: {generated_files:?}"
        );
        assert!(
            has_unit_for("skip\\x2ddefault"),
            "generator must emit default entry: {generated_files:?}"
        );
        assert!(
            !has_unit_for("dbus\\x2dno\\x2dexec"),
            "generator must skip DBusActivatable without Exec: {generated_files:?}"
        );
        assert!(
            has_unit_for("dbus\\x2dwith\\x2dexec"),
            "generator must emit DBusActivatable with Exec: {generated_files:?}"
        );

        if is_systemd_xdg_autostart_active() {
            let out = Command::new(&current_exe)
                .args([
                    "--exact",
                    "linux_xdg_systemd_skip_matches_real_systemd_generator_and_non_systemd_session",
                    "--nocapture",
                ])
                .env(CHILD_MODE, "systemd")
                .env("XDG_CONFIG_HOME", &xdg)
                .env("XDG_CONFIG_DIRS", &empty_sys)
                .env_remove("XDG_CURRENT_DESKTOP")
                .env_remove("SNAP")
                .output()
                .expect("spawn systemd child");
            assert!(
                out.status.success(),
                "systemd child failed: stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_classic_vs_strict_snap_e2e_subprocess() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    const CHILD_MODE: &str = "NSH_AUTOSTART_TEST_SNAP_CONFINEMENT_MODE";

    if let Some(mode) = std::env::var_os(CHILD_MODE) {
        let sys = make_system(true);
        if mode == "classic" {
            assert!(Autostart::available(sys.clone()).expect("available"));
            let enabled = Autostart::enable(
                AutostartConfig {
                    id: "dev.nsh.classic-snap".to_owned(),
                    name: "Classic Snap".to_owned(),
                    executable: Some("/bin/sh".to_owned()),
                    args: None,
                    hidden: None,
                    comment: None,
                },
                sys.clone(),
            )
            .expect("classic snap enable must succeed");
            assert!(enabled.enabled);
            let status = Autostart::status("dev.nsh.classic-snap".to_owned(), sys.clone()).expect("status");
            assert!(status.enabled);
            Autostart::disable("dev.nsh.classic-snap".to_owned(), sys.clone()).expect("disable");
            let after_disable = Autostart::status("dev.nsh.classic-snap".to_owned(), sys).expect("status");
            assert!(!after_disable.enabled);
        } else if mode == "strict" {
            assert!(!Autostart::available(sys.clone()).expect("available"));
            let err = Autostart::enable(
                AutostartConfig {
                    id: "dev.nsh.strict-snap".to_owned(),
                    name: "Strict Snap".to_owned(),
                    executable: Some("/bin/sh".to_owned()),
                    args: None,
                    hidden: None,
                    comment: None,
                },
                sys,
            )
            .expect_err("strict snap enable must return UNAVAILABLE");
            assert_eq!(err.code(), Some(codes::UNAVAILABLE));
        } else {
            panic!("unexpected mode");
        }
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let xdg = dir.path().join("xdg");
    let empty_sys = dir.path().join("empty-sys");
    std::fs::create_dir_all(&empty_sys).expect("mkdir empty-sys");
    let current_exe = std::env::current_exe().expect("current_exe");

    for (mode, snap_yaml_body) in [
        ("classic", "name: test-nsh\nversion: '1.0'\nconfinement: classic\n"),
        ("classic", "name: test-nsh\nversion: '1.0'\n\"confinement\": classic\n"),
        ("classic", "  name: test-nsh\n  version: '1.0'\n  confinement: classic\n"),
        ("strict", "name: test-nsh\nversion: '1.0'\nconfinement: strict\n"),
        ("strict", "name: test-nsh\nversion: '1.0'\napps:\n  \"confinement\": classic\n"),
        ("strict", "  name: test-nsh\n  apps:\n    confinement: classic\n"),
    ] {
        static SNAP_DIR_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let seq = SNAP_DIR_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let snap_root = dir.path().join(format!("snap-{mode}-{seq}"));
        let snap_bin = snap_root.join("bin/test-bin");
        std::fs::create_dir_all(snap_bin.parent().expect("parent")).expect("mkdir bin");
        std::fs::create_dir_all(snap_root.join("meta")).expect("mkdir meta");
        std::fs::write(snap_root.join("meta/snap.yaml"), snap_yaml_body).expect("write snap.yaml");
        std::fs::copy(&current_exe, &snap_bin).expect("copy test binary");
        std::fs::set_permissions(&snap_bin, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let mut cmd = Command::new(&snap_bin);
        cmd.args([
            "--exact",
            "linux_classic_vs_strict_snap_e2e_subprocess",
            "--nocapture",
        ])
        .env(CHILD_MODE, mode)
        .env("SNAP", &snap_root)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("XDG_CONFIG_DIRS", &empty_sys);
        let out = run_command_retry_etxtbsy(&mut cmd);
        assert!(
            out.status.success(),
            "snap {mode} child failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Strict snap must not have created any entry on host config dir.
    let store = AutostartStore::with_xdg_config_home(&xdg);
    assert!(
        store
            .read_entry("dev.nsh.strict-snap")
            .expect("read strict")
            .is_none()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_umask_0777_atomic_write_and_enable_preserves_0600_readable_entry() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::process::Command;

    const CHILD_ENV: &str = "NSH_AUTOSTART_TEST_UMASK_0777_CHILD";
    const HOME_ENV: &str = "NSH_AUTOSTART_TEST_UMASK_HOME";

    if std::env::var_os(CHILD_ENV).is_some() {
        let sys = make_system(true);
        let xdg_root = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").expect("XDG_CONFIG_HOME"));
        let mac_home = PathBuf::from(std::env::var_os(HOME_ENV).expect("HOME_ENV"));

        // Apply restrictive umask 0777 BEFORE any autostart or Library/LaunchAgents dir exists!
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o777));

        // 1. First-time XDG enable when <xdg>/autostart does not exist yet.
        let first = Autostart::enable(
            AutostartConfig {
                id: "dev.nsh.umask-0777".to_owned(),
                name: "First Under 0777".to_owned(),
                executable: Some("/bin/sh".to_owned()),
                args: None,
                hidden: None,
                comment: None,
            },
            sys.clone(),
        )
        .expect("first enable under umask 0777 must succeed");
        assert!(first.enabled);
        let entry_path = first.entry_path.expect("entry_path");
        assert_eq!(std::fs::metadata(&entry_path).expect("stat").mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::metadata(xdg_root.join("autostart"))
                .expect("stat autostart")
                .mode()
                & 0o777,
            0o700
        );
        // Pre-existing parent dir permissions must remain unchanged (0o755).
        assert_eq!(std::fs::metadata(&xdg_root).expect("stat xdg root").mode() & 0o777, 0o755);

        // 2. Overwrite existing entry under umask 0777 and read back via Autostart::status.
        let overwritten = Autostart::enable(
            AutostartConfig {
                id: "dev.nsh.umask-0777".to_owned(),
                name: "Overwritten Under 0777".to_owned(),
                executable: Some("/bin/sh".to_owned()),
                args: Some(vec!["-c".to_owned(), "true".to_owned()]),
                hidden: None,
                comment: None,
            },
            sys.clone(),
        )
        .expect("overwrite under umask 0777 must succeed");
        assert!(overwritten.enabled);
        assert_eq!(std::fs::metadata(&entry_path).expect("stat").mode() & 0o777, 0o600);
        let status = Autostart::status("dev.nsh.umask-0777".to_owned(), sys)
            .expect("status after umask 0777 overwrite must succeed");
        assert!(status.enabled);

        // 3. First-time LaunchAgentStore enable when nested Library/LaunchAgents do not exist yet.
        let launch_dir = mac_home.join("Library").join("LaunchAgents");
        let mac_store = LaunchAgentStore::with_dir(&launch_dir);
        let plist_path = mac_store
            .enable("dev.nsh.umask-mac", "/bin/sh", &[], false)
            .expect("first LaunchAgent enable under umask 0777 must succeed");
        assert_eq!(std::fs::metadata(&plist_path).expect("stat plist").mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::metadata(mac_home.join("Library"))
                .expect("stat Library")
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(std::fs::metadata(&launch_dir).expect("stat LaunchAgents").mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&mac_home).expect("stat mac_home").mode() & 0o777, 0o755);
        let (_, parsed) = mac_store
            .read_entry("dev.nsh.umask-mac")
            .expect("read back plist")
            .expect("present");
        assert_eq!(parsed.label, "dev.nsh.umask-mac");
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let xdg = dir.path().join("xdg");
    let mac_home = dir.path().join("mac-home");
    let empty_sys = dir.path().join("empty-sys");
    std::fs::create_dir_all(&xdg).expect("create xdg parent");
    std::fs::create_dir_all(&mac_home).expect("create mac_home parent");
    std::fs::create_dir_all(&empty_sys).expect("mkdir empty-sys");
    std::fs::set_permissions(&xdg, std::fs::Permissions::from_mode(0o755)).expect("chmod xdg 755");
    std::fs::set_permissions(&mac_home, std::fs::Permissions::from_mode(0o755)).expect("chmod mac_home 755");

    let current_exe = std::env::current_exe().expect("current_exe");
    let out = Command::new(&current_exe)
        .args([
            "--exact",
            "linux_umask_0777_atomic_write_and_enable_preserves_0600_readable_entry",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .env(HOME_ENV, &mac_home)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("XDG_CONFIG_DIRS", &empty_sys)
        .env_remove("SNAP")
        .output()
        .expect("spawn umask 0777 child");
    assert!(
        out.status.success(),
        "umask 0777 child failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_systemd_exec_preregistration_phase_and_systemd_bools_match_generator() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use nsh_autostart::{find_systemd_xdg_autostart_generator, is_systemd_xdg_autostart_active};

    const CHILD_MODE: &str = "NSH_AUTOSTART_TEST_R17_SYSTEMD_MODE";
    const FUTURE_EXE_ENV: &str = "NSH_AUTOSTART_TEST_R17_FUTURE_EXE";

    if let Some(mode) = std::env::var_os(CHILD_MODE) {
        let sys = make_system(true);
        let future_exe = std::env::var(FUTURE_EXE_ENV).expect("future exe env");
        match mode.to_str().unwrap_or("") {
            "preregister" => {
                // Enable for a not-yet-installed executable must still write the .desktop file,
                // returning enabled=false in a systemd session until the binary is installed.
                let st = Autostart::enable(
                    AutostartConfig {
                        id: "dev.nsh.future-app".to_owned(),
                        name: "Future App".to_owned(),
                        executable: Some(future_exe),
                        args: None,
                        hidden: None,
                        comment: None,
                    },
                    sys.clone(),
                )
                .expect("pre-registration enable must write desktop entry");
                assert!(st.entry_path.is_some());
                assert!(!st.enabled);
                let queried = Autostart::status("dev.nsh.future-app".to_owned(), sys).expect("status");
                assert!(!queried.enabled);
                assert!(queried.entry_path.is_some());
            },
            "after-install-unset" => {
                let st = Autostart::status("dev.nsh.future-app".to_owned(), sys.clone()).expect("status");
                assert!(st.enabled);
                assert!(!Autostart::is_enabled("dev.nsh.skip-yes".to_owned(), sys.clone()).expect("yes"));
                assert!(Autostart::is_enabled("dev.nsh.skip-no".to_owned(), sys.clone()).expect("no"));
                assert!(!Autostart::is_enabled("dev.nsh.skip-on".to_owned(), sys.clone()).expect("on"));
                assert!(Autostart::is_enabled("dev.nsh.skip-off".to_owned(), sys.clone()).expect("off"));
                assert!(
                    !Autostart::is_enabled("dev.nsh.phase-gnome".to_owned(), sys.clone())
                        .expect("phase-gnome")
                );
                assert!(
                    !Autostart::is_enabled("dev.nsh.phase-gnome-kde".to_owned(), sys.clone())
                        .expect("phase-gnome-kde unset")
                );
                assert!(Autostart::is_enabled("dev.nsh.phase-any".to_owned(), sys).expect("phase-any unset"));
            },
            "after-install-gnome" => {
                assert!(
                    !Autostart::is_enabled("dev.nsh.phase-gnome".to_owned(), sys.clone())
                        .expect("phase-gnome")
                );
                assert!(
                    !Autostart::is_enabled("dev.nsh.phase-gnome-kde".to_owned(), sys.clone())
                        .expect("phase-gnome-kde gnome")
                );
                assert!(
                    !Autostart::is_enabled("dev.nsh.phase-any".to_owned(), sys).expect("phase-any gnome")
                );
            },
            "after-install-kde" => {
                assert!(
                    !Autostart::is_enabled("dev.nsh.phase-gnome".to_owned(), sys.clone())
                        .expect("phase-gnome kde")
                );
                assert!(
                    Autostart::is_enabled("dev.nsh.phase-gnome-kde".to_owned(), sys.clone())
                        .expect("phase-gnome-kde kde")
                );
                assert!(Autostart::is_enabled("dev.nsh.phase-any".to_owned(), sys).expect("phase-any kde"));
            },
            "after-install-xfce" => {
                assert!(
                    !Autostart::is_enabled("dev.nsh.phase-gnome".to_owned(), sys.clone())
                        .expect("phase-gnome xfce")
                );
                assert!(
                    !Autostart::is_enabled("dev.nsh.phase-gnome-kde".to_owned(), sys.clone())
                        .expect("phase-gnome-kde xfce")
                );
                assert!(Autostart::is_enabled("dev.nsh.phase-any".to_owned(), sys).expect("phase-any xfce"));
            },
            "non-systemd" => {
                assert!(Autostart::is_enabled("dev.nsh.skip-yes".to_owned(), sys.clone()).expect("yes"));
                assert!(Autostart::is_enabled("dev.nsh.skip-no".to_owned(), sys.clone()).expect("no"));
                assert!(Autostart::is_enabled("dev.nsh.skip-on".to_owned(), sys.clone()).expect("on"));
                assert!(Autostart::is_enabled("dev.nsh.skip-off".to_owned(), sys.clone()).expect("off"));
                assert!(Autostart::is_enabled("dev.nsh.phase-any".to_owned(), sys).expect("phase-any"));
            },
            other => panic!("unexpected mode: {other}"),
        }
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let xdg = dir.path().join("xdg");
    let empty_sys = dir.path().join("empty-sys");
    std::fs::create_dir_all(&empty_sys).expect("mkdir empty-sys");
    let future_exe = dir.path().join("future-app");
    let real_exe = dir.path().join("installed-app");
    std::fs::write(&real_exe, "#!/bin/sh\nexit 0\n").expect("write installed-app");
    std::fs::set_permissions(&real_exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let real_exe_str = real_exe.to_str().expect("utf8");

    let store = AutostartStore::with_xdg_config_home(&xdg);
    for (id, extra) in [
        ("dev.nsh.skip-yes", "X-systemd-skip=yes\n"),
        ("dev.nsh.skip-no", "X-systemd-skip=no\n"),
        ("dev.nsh.skip-on", "X-systemd-skip=on\n"),
        ("dev.nsh.skip-off", "X-systemd-skip=off\n"),
        (
            "dev.nsh.phase-gnome",
            "OnlyShowIn=GNOME;\nX-GNOME-Autostart-Phase=Initialization\n",
        ),
        (
            "dev.nsh.phase-gnome-kde",
            "OnlyShowIn=GNOME;KDE;\nX-GNOME-Autostart-Phase=Initialization\n",
        ),
        ("dev.nsh.phase-any", "X-GNOME-Autostart-Phase=Initialization\n"),
    ] {
        let path = store.entry_path(id).expect("path");
        let content = format!(
            "[Desktop Entry]\nType=Application\nName={id}\nExec={real_exe_str}\nX-GNOME-Autostart-enabled=true\n{extra}"
        );
        atomic_write(&path, content.as_bytes()).expect("write entry");
    }

    let current_exe = std::env::current_exe().expect("current_exe");

    // 1. Non-systemd session: X-systemd-skip=yes/on and X-GNOME-Autostart-Phase do not disable.
    let plain_runtime = dir.path().join("plain-runtime");
    std::fs::create_dir_all(&plain_runtime).expect("mkdir plain-runtime");
    let out = Command::new(&current_exe)
        .args([
            "--exact",
            "linux_systemd_exec_preregistration_phase_and_systemd_bools_match_generator",
            "--nocapture",
        ])
        .env(CHILD_MODE, "non-systemd")
        .env(FUTURE_EXE_ENV, &future_exe)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("XDG_CONFIG_DIRS", &empty_sys)
        .env("XDG_RUNTIME_DIR", &plain_runtime)
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("XDG_CURRENT_DESKTOP")
        .env_remove("SNAP")
        .output()
        .expect("spawn non-systemd child");
    assert!(
        out.status.success(),
        "non-systemd child failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Cross-verify against REAL systemd-xdg-autostart-generator + live systemd session (when active).
    if let Some(generator) = find_systemd_xdg_autostart_generator() {
        let run_generator = |out_dir: &std::path::Path| -> Vec<String> {
            std::fs::create_dir_all(out_dir).expect("mkdir gen out");
            let status = Command::new(&generator)
                .args([out_dir, out_dir, out_dir])
                .env("XDG_CONFIG_HOME", &xdg)
                .env("XDG_CONFIG_DIRS", &empty_sys)
                .env_remove("XDG_CURRENT_DESKTOP")
                .output()
                .expect("run systemd-xdg-autostart-generator");
            assert!(
                status.status.success(),
                "generator failed: {}",
                String::from_utf8_lossy(&status.stderr)
            );
            std::fs::read_dir(out_dir)
                .expect("read gen out")
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        };
        let has_unit = |files: &[String], needle: &str| {
            files
                .iter()
                .any(|name| name.contains(needle) && name.ends_with("@autostart.service"))
        };

        if is_systemd_xdg_autostart_active() {
            // Pre-register future-app before binary exists.
            let out = Command::new(&current_exe)
                .args([
                    "--exact",
                    "linux_systemd_exec_preregistration_phase_and_systemd_bools_match_generator",
                    "--nocapture",
                ])
                .env(CHILD_MODE, "preregister")
                .env(FUTURE_EXE_ENV, &future_exe)
                .env("XDG_CONFIG_HOME", &xdg)
                .env("XDG_CONFIG_DIRS", &empty_sys)
                .env_remove("XDG_CURRENT_DESKTOP")
                .env_remove("SNAP")
                .output()
                .expect("spawn preregister child");
            assert!(
                out.status.success(),
                "preregister child failed: stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        } else {
            store
                .enable(
                    "dev.nsh.future-app",
                    "Future App",
                    future_exe.to_str().expect("utf8"),
                    &[],
                    false,
                    None,
                )
                .expect("write future-app");
        }

        let before_files = run_generator(&dir.path().join("gen-before"));
        assert!(
            !has_unit(&before_files, "future\\x2dapp"),
            "missing Exec must not generate unit"
        );
        assert!(
            !has_unit(&before_files, "skip\\x2dyes"),
            "X-systemd-skip=yes must not generate unit"
        );
        assert!(has_unit(&before_files, "skip\\x2dno"), "X-systemd-skip=no must generate unit");
        assert!(
            !has_unit(&before_files, "skip\\x2don"),
            "X-systemd-skip=on must not generate unit"
        );
        assert!(has_unit(&before_files, "skip\\x2doff"), "X-systemd-skip=off must generate unit");
        assert!(
            !has_unit(&before_files, "phase\\x2dgnome@"),
            "X-GNOME-Autostart-Phase with OnlyShowIn=GNOME must not generate unit: {before_files:?}"
        );
        assert!(
            has_unit(&before_files, "phase\\x2dgnome\\x2dkde"),
            "X-GNOME-Autostart-Phase with OnlyShowIn=GNOME;KDE; must generate unit: {before_files:?}"
        );
        assert!(
            has_unit(&before_files, "phase\\x2dany"),
            "X-GNOME-Autostart-Phase without OnlyShowIn must generate unit on systemd >= 254: {before_files:?}"
        );

        // Install the future-app binary -> generator now creates the unit and status flips to true!
        std::fs::write(&future_exe, "#!/bin/sh\nexit 0\n").expect("install future-app");
        std::fs::set_permissions(&future_exe, std::fs::Permissions::from_mode(0o755))
            .expect("chmod future-app");

        let after_files = run_generator(&dir.path().join("gen-after"));
        assert!(
            has_unit(&after_files, "future\\x2dapp"),
            "installed Exec must now generate unit: {after_files:?}"
        );

        if is_systemd_xdg_autostart_active() {
            for (mode, desktop) in [
                ("after-install-unset", None),
                ("after-install-gnome", Some("GNOME")),
                ("after-install-gnome", Some("ubuntu:GNOME")),
                ("after-install-kde", Some("KDE")),
                ("after-install-xfce", Some("XFCE")),
            ] {
                let mut cmd = Command::new(&current_exe);
                cmd.args([
                    "--exact",
                    "linux_systemd_exec_preregistration_phase_and_systemd_bools_match_generator",
                    "--nocapture",
                ])
                .env(CHILD_MODE, mode)
                .env(FUTURE_EXE_ENV, &future_exe)
                .env("XDG_CONFIG_HOME", &xdg)
                .env("XDG_CONFIG_DIRS", &empty_sys)
                .env_remove("SNAP");
                match desktop {
                    Some(val) => {
                        cmd.env("XDG_CURRENT_DESKTOP", val);
                    },
                    None => {
                        cmd.env_remove("XDG_CURRENT_DESKTOP");
                    },
                }
                let out = cmd.output().expect("spawn after-install child");
                assert!(
                    out.status.success(),
                    "{mode} ({desktop:?}) failed: stdout={} stderr={}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
    }
}
