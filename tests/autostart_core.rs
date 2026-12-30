//! Pure-Rust integration tests for `libautostart` (zero mocks, zero `nsh-core` dependency).

use std::path::PathBuf;

#[cfg(target_os = "linux")]
use libautostart::{
    AutostartConfig, ERR_FEATURE_UNAVAILABLE_ON_PLATFORM, disable_id, enable, is_enabled, query_status,
    set_enabled,
};
use libautostart::{
    AutostartStore, LaunchAgentStore, atomic_write, format_desktop_entry, format_launch_agent_plist,
    format_windows_command, parse_desktop_entry, parse_launch_agent_plist, prepare_windows_entry,
    validate_id,
};

#[cfg(target_os = "linux")]
#[test]
fn pure_rust_manager_api_roundtrip_in_isolated_xdg() {
    const CHILD_ENV: &str = "LIBAUTOSTART_PURE_XDG_CHILD";

    if let Some(xdg_root_os) = std::env::var_os(CHILD_ENV) {
        let xdg_root = PathBuf::from(xdg_root_os);
        let cfg = AutostartConfig {
            id: "dev.libautostart.pure-e2e".to_owned(),
            name: "Pure Rust E2E".to_owned(),
            executable: Some("/usr/bin/env".to_owned()),
            args: Some(vec!["true".to_owned()]),
            hidden: Some(false),
            comment: Some("Pure Rust manager API test".to_owned()),
        };

        assert!(libautostart::is_supported());
        assert!(!is_enabled(&cfg.id).expect("initially disabled"));

        let enabled_status = enable(cfg.clone()).expect("pure-rust enable");
        assert!(enabled_status.enabled);
        assert!(enabled_status.supported);
        assert_eq!(enabled_status.scope, "user");
        let entry_path = PathBuf::from(enabled_status.entry_path.expect("entry_path"));
        assert!(entry_path.starts_with(&xdg_root));
        assert!(entry_path.is_file());
        assert!(is_enabled(&cfg.id).expect("now enabled"));

        let queried = query_status(&cfg.id).expect("query_status");
        assert!(queried.enabled);

        let off = set_enabled(cfg.clone(), false).expect("set_enabled(false)");
        assert!(!off.enabled);
        assert!(!entry_path.exists());
        assert!(!is_enabled(&cfg.id).expect("disabled again"));

        disable_id(&cfg.id).expect("idempotent disable_id");
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("pure_rust_manager_api_roundtrip_in_isolated_xdg")
        .env(CHILD_ENV, tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .output()
        .expect("spawn isolated pure-rust subprocess");

    assert!(
        output.status.success(),
        "isolated pure-rust subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn xdg_desktop_enable_parse_roundtrip_and_disable_on_real_disk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    let args = vec![
        "--profile".to_owned(),
        "Default User".to_owned(),
        "--quote=\"hello $HOME \\path\"".to_owned(),
    ];
    let path = store
        .enable(
            "dev.nsh.example-app",
            "Example App",
            "/opt/Example App/bin/example",
            &args,
            false,
            Some("Starts Example App at login"),
        )
        .expect("enable xdg autostart");

    assert!(path.is_file(), "desktop file should exist on disk");
    let raw = std::fs::read_to_string(&path).expect("read .desktop file");
    let parsed = parse_desktop_entry(&raw).expect("parse .desktop file");
    assert_eq!(parsed.name, "Example App");
    assert!(!parsed.hidden);
    assert!(parsed.enabled);
    assert_eq!(parsed.comment.as_deref(), Some("Starts Example App at login"));
    assert_eq!(parsed.exec_args[0], "/opt/Example App/bin/example");
    assert_eq!(&parsed.exec_args[1..], args.as_slice());

    let (_, read_back) = store
        .read_entry("dev.nsh.example-app")
        .expect("read_entry")
        .expect("entry should exist");
    assert_eq!(read_back, parsed);

    store.disable("dev.nsh.example-app").expect("disable entry");
    assert!(!path.exists(), "desktop file should be removed");
    assert!(
        store
            .read_entry("dev.nsh.example-app")
            .expect("read_entry after disable")
            .is_none()
    );

    // Idempotent disable succeeds cleanly.
    store.disable("dev.nsh.example-app").expect("idempotent disable");
}

#[test]
fn macos_plist_generation_and_xml_parse_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    let args = vec![
        "--background".to_owned(),
        "--workspace".to_owned(),
        "/Users/demo/My Project & Notes".to_owned(),
    ];
    let path = store
        .enable(
            "dev.nsh.agent",
            "/Applications/NSH Demo.app/Contents/MacOS/nsh-demo",
            &args,
            true,
        )
        .expect("enable plist");

    let raw = std::fs::read_to_string(&path).expect("read plist");
    let parsed = parse_launch_agent_plist(&raw).expect("parse plist XML");
    assert_eq!(parsed.label, "dev.nsh.agent");
    assert!(parsed.run_at_load);
    assert_eq!(
        parsed.program_arguments[0],
        "/Applications/NSH Demo.app/Contents/MacOS/nsh-demo"
    );
    assert_eq!(&parsed.program_arguments[1..], args.as_slice());

    store.disable("dev.nsh.agent").expect("disable plist");
    assert!(!path.exists());
    store.disable("dev.nsh.agent").expect("idempotent disable");
}

#[test]
fn windows_command_formatting_handles_spaces_and_quotes() {
    let cmd = format_windows_command(
        r"C:\Program Files\NSH App\nsh.exe",
        &["--flag".to_owned(), "two words".to_owned()],
    )
    .expect("format windows cmd");
    assert_eq!(cmd, r#""C:\Program Files\NSH App\nsh.exe" --flag "two words""#);
}

#[test]
fn invalid_ids_rejected_with_einval() {
    for bad in ["", ".", "..", "../evil", "foo/bar", r"foo\bar", "bad id", "a\0b"] {
        let err = validate_id(bad).expect_err(&format!("id `{bad}` must be rejected"));
        assert_eq!(err.code(), "EINVAL", "unexpected code for `{bad}`");
    }
}

#[test]
fn xdg_exec_percent_escaping_and_whitespace_preservation_roundtrip() {
    let exe = "/opt/100% App/bin";
    let args = vec!["--format=%s/%f/%u/100%".to_owned(), "plain".to_owned()];
    let desktop = format_desktop_entry("  App Trailing  ", exe, &args, false, Some("  Comment Trailing  "))
        .expect("format desktop entry");

    // AS-1: literal `%` must be written as `%%` in Exec=.
    assert!(
        desktop.contains("Exec=\"/opt/100%% App/bin\" --format=%%s/%%f/%%u/100%% plain\n"),
        "unexpected Exec= formatting:\n{desktop}"
    );

    let parsed = parse_desktop_entry(&desktop).expect("parse formatted desktop entry");
    // AS-2: leading and trailing whitespace in Name= and Comment= must be preserved.
    assert_eq!(parsed.name, "  App Trailing  ");
    assert_eq!(parsed.comment.as_deref(), Some("  Comment Trailing  "));
    assert_eq!(parsed.exec_args[0], exe);
    assert_eq!(&parsed.exec_args[1..], args.as_slice());
}

#[test]
fn xdg_hidden_true_remains_enabled_and_preserves_hidden_hint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    let path = store
        .enable("dev.nsh.hidden", "HiddenApp", "/usr/bin/true", &[], true, None)
        .expect("enable hidden autostart");
    let raw = std::fs::read_to_string(&path).expect("read .desktop");
    assert!(raw.contains("Hidden=false\n"), "{raw}");
    assert!(raw.contains("X-GNOME-Autostart-enabled=true\n"), "{raw}");
    assert!(raw.contains("X-NSH-Hidden=true\n"), "{raw}");

    let parsed = parse_desktop_entry(&raw).expect("parse hidden desktop entry");
    assert!(parsed.enabled, "hidden: true must remain enabled on XDG");
    assert!(parsed.hidden, "hidden hint should round-trip");
}

#[test]
fn macos_plist_parser_isolates_nested_dicts_and_handles_explicit_bool_tags() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.test</string>
  <key>EnvironmentVariables</key><dict><key>Label</key><string>hijacked</string><key>RunAtLoad</key><false></false></dict>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string></array>
  <key>RunAtLoad</key><true></true>
</dict></plist>"#;

    let parsed = parse_launch_agent_plist(xml).expect("parse plist with nested dict");
    assert_eq!(parsed.label, "dev.nsh.test");
    assert_eq!(parsed.program_arguments, vec!["/usr/bin/true".to_owned()]);
    assert!(parsed.run_at_load);

    let xml_false = xml.replace("<true></true>", "<false></false>");
    let parsed_false = parse_launch_agent_plist(&xml_false).expect("parse false tag");
    assert!(!parsed_false.run_at_load);
}

#[test]
fn atomic_write_preserves_preexisting_conflicting_temp_file() {
    const CHILD_ENV: &str = "NSH_AUTOSTART_ATOMIC_COLLISION_CHILD";
    if let Some(dir_os) = std::env::var_os(CHILD_ENV) {
        let dir = PathBuf::from(dir_os);
        // Fresh subprocess always starts TMP_COUNTER at 1.
        let colliding = dir.join(format!(".nsh-autostart.tmp.{}.1", std::process::id()));
        std::fs::write(&colliding, b"existing-owner-data").expect("seed colliding tmp");

        let target = dir.join("target.desktop");
        let err = atomic_write(&target, b"new-data").expect_err("collision must fail");
        assert_eq!(err.code(), "EEXIST");
        assert_eq!(
            std::fs::read(&colliding).expect("preexisting tmp must remain intact"),
            b"existing-owner-data"
        );
        assert!(!target.exists());

        // Subsequent write uses seq 2 and succeeds cleanly.
        atomic_write(&target, b"new-data").expect("second atomic_write succeeds");
        assert_eq!(std::fs::read(&target).expect("read target"), b"new-data");
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg("atomic_write_preserves_preexisting_conflicting_temp_file")
        .env(CHILD_ENV, tmp.path())
        .output()
        .expect("spawn collision subprocess");
    assert!(
        output.status.success(),
        "collision subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn long_ids_respect_255_byte_filename_limit_with_short_temp_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    let id_240 = "a".repeat(240);
    let id_250 = "b".repeat(250);

    let xdg = AutostartStore::with_xdg_config_home(dir.path().join("xdg"));
    let desktop_path = xdg
        .enable(&id_240, "LongApp", "/usr/bin/true", &[], false, None)
        .expect("240-byte id + .desktop fits in 255 bytes");
    assert!(desktop_path.is_file());
    assert!(xdg.read_entry(&id_240).expect("read 240").is_some());
    xdg.disable(&id_240).expect("disable 240");
    assert_eq!(
        xdg.enable(&id_250, "TooLong", "/usr/bin/true", &[], false, None)
            .expect_err("250-byte id + .desktop exceeds 255 bytes")
            .code(),
        "EINVAL"
    );

    let mac = LaunchAgentStore::with_dir(dir.path().join("agents"));
    let plist_path = mac
        .enable(&id_240, "/usr/bin/true", &[], false)
        .expect("240-byte id + .plist fits in 255 bytes");
    assert!(plist_path.is_file());
    assert!(mac.read_entry(&id_240).expect("read 240 plist").is_some());
    mac.disable(&id_240).expect("disable 240 plist");
    assert_eq!(
        mac.enable(&id_250, "/usr/bin/true", &[], false)
            .expect_err("250-byte id + .plist exceeds 255 bytes")
            .code(),
        "EINVAL"
    );
}

#[test]
fn xdg_rejects_empty_exec_and_unsupported_control_chars_while_allowing_empty_arg() {
    for bad_exec in [
        "[Desktop Entry]\nType=Application\nName=Empty\nExec=\n",
        "[Desktop Entry]\nType=Application\nName=Spaces\nExec=   \t \n",
        "[Desktop Entry]\nType=Application\nName=QuotedEmpty\nExec=\"\"\n",
    ] {
        let err = parse_desktop_entry(bad_exec).expect_err("empty Exec must fail");
        assert_eq!(err.code(), "EINVAL");
    }

    let ok = parse_desktop_entry("[Desktop Entry]\nType=Application\nName=Ok\nExec=/usr/bin/true \"\"\n")
        .expect("empty non-first arg is allowed");
    assert_eq!(ok.exec_args, vec!["/usr/bin/true".to_owned(), String::new()]);

    let ff_err = format_desktop_entry("App", "/usr/bin/true", &["left\u{000c}right".to_owned()], false, None)
        .expect_err("form feed must be rejected");
    assert_eq!(ff_err.code(), "EINVAL");

    let tab_roundtrip = format_desktop_entry(
        "App",
        "/usr/bin/true",
        &["left\tright".to_owned(), String::new(), "a b".to_owned()],
        false,
        None,
    )
    .expect("tab and empty arg allowed");
    let parsed = parse_desktop_entry(&tab_roundtrip).expect("roundtrip tab/empty/space");
    assert_eq!(
        parsed.exec_args,
        vec![
            "/usr/bin/true".to_owned(),
            "left\tright".to_owned(),
            String::new(),
            "a b".to_owned(),
        ]
    );
}

#[test]
fn macos_plist_validates_xml10_truncation_program_key_and_cdata() {
    for bad in [
        "bad\u{0001}char",
        "bad\u{000b}char",
        "bad\u{fffe}char",
        "bad\u{ffff}char",
    ] {
        let err = format_launch_agent_plist("dev.nsh.xml", "/usr/bin/true", &[bad.to_owned()], false)
            .expect_err("illegal XML 1.0 char must fail");
        assert_eq!(err.code(), "EINVAL");
    }

    let valid_xml = format_launch_agent_plist(
        "dev.nsh.xml",
        "/usr/bin/true",
        &["tab\tok".to_owned(), "中文🚀 & <tag>".to_owned()],
        false,
    )
    .expect("valid XML 1.0 chars succeed");
    let parsed_valid = parse_launch_agent_plist(&valid_xml).expect("parse valid XML 1.0");
    assert_eq!(
        parsed_valid.program_arguments,
        vec![
            "/usr/bin/true".to_owned(),
            "tab\tok".to_owned(),
            "中文🚀 & <tag>".to_owned(),
        ]
    );

    // Truncated plist documents must be rejected.
    for truncated in [
        valid_xml.trim_end().strip_suffix("</plist>").unwrap().to_owned(),
        valid_xml
            .trim_end()
            .strip_suffix("</dict>\n</plist>")
            .unwrap()
            .to_owned(),
    ] {
        let err = parse_launch_agent_plist(&truncated).expect_err("truncated plist must fail");
        assert_eq!(err.code(), "EINVAL");
    }

    // Program-only LaunchAgent is valid per launchd.plist(5).
    let program_only = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.prog</string>
  <key>Program</key><string>/usr/local/bin/daemon</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let parsed_prog = parse_launch_agent_plist(program_only).expect("Program-only plist");
    assert_eq!(parsed_prog.label, "dev.nsh.prog");
    assert_eq!(parsed_prog.program_arguments, vec!["/usr/local/bin/daemon".to_owned()]);
    assert!(parsed_prog.run_at_load);

    // CDATA sections preserve raw literal content without entity unescaping.
    let cdata_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string><![CDATA[dev.nsh.cdata]]></string>
  <key>ProgramArguments</key><array>
    <string>/usr/bin/echo</string>
    <string>prefix <![CDATA[a &amp; b]]> suffix</string>
  </array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let parsed_cdata = parse_launch_agent_plist(cdata_xml).expect("CDATA plist");
    assert_eq!(parsed_cdata.label, "dev.nsh.cdata");
    assert_eq!(
        parsed_cdata.program_arguments,
        vec!["/usr/bin/echo".to_owned(), "prefix a &amp; b suffix".to_owned(),]
    );
}

#[test]
fn xdg_minimal_hidden_override_parses_as_disabled_while_false_requires_name_and_exec() {
    let minimal_hidden = "[Desktop Entry]\nHidden=true\n";
    let parsed = parse_desktop_entry(minimal_hidden).expect("minimal Hidden=true override must parse");
    assert!(!parsed.enabled);
    assert!(!parsed.hidden);
    assert!(parsed.name.is_empty());
    assert!(parsed.exec_args.is_empty());
    assert_eq!(parsed.comment, None);

    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());
    let override_path = store.entry_path("dev.nsh.hidden-override").expect("entry path");
    atomic_write(&override_path, minimal_hidden.as_bytes()).expect("write minimal hidden override");

    let (read_path, read_entry) = store
        .read_entry("dev.nsh.hidden-override")
        .expect("read minimal hidden override")
        .expect("override entry present");
    assert_eq!(read_path, override_path);
    assert!(!read_entry.enabled);
    assert!(read_entry.name.is_empty());
    assert!(read_entry.exec_args.is_empty());

    // Hidden=false (or absent) still requires Name and Exec.
    for invalid in [
        "[Desktop Entry]\nHidden=false\n",
        "[Desktop Entry]\nName=App\nHidden=false\n",
        "[Desktop Entry]\nExec=/usr/bin/true\nHidden=false\n",
    ] {
        let err = parse_desktop_entry(invalid).expect_err("non-hidden entry missing Name/Exec must fail");
        assert_eq!(err.code(), "EINVAL");
    }
}

#[test]
fn xdg_store_disable_writes_hidden_override_for_system_entry_and_deletes_user_only_entry() {
    let user_cfg = tempfile::tempdir().expect("user config dir");
    let sys_cfg = tempfile::tempdir().expect("system config dir");

    let sys_autostart = sys_cfg.path().join("autostart");
    std::fs::create_dir_all(&sys_autostart).expect("create system autostart dir");
    let sys_entry_path = sys_autostart.join("dev.nsh.sysapp.desktop");
    let sys_content = format_desktop_entry("System App", "/usr/bin/true", &[], false, None)
        .expect("format system desktop entry");
    std::fs::write(&sys_entry_path, &sys_content).expect("write system desktop entry");

    let store = AutostartStore::with_xdg_dirs(user_cfg.path(), vec![sys_cfg.path().to_path_buf()]);

    // Only system entry exists -> effective status is enabled from system path.
    let (found_path, found_entry) = store
        .read_entry("dev.nsh.sysapp")
        .expect("read system entry")
        .expect("system entry visible");
    assert_eq!(found_path, sys_entry_path);
    assert!(found_entry.enabled);

    // Disable writes a minimal user Hidden=true override instead of leaving system entry active.
    store.disable("dev.nsh.sysapp").expect("disable system entry");
    let user_override = store.entry_path("dev.nsh.sysapp").expect("user override path");
    assert!(user_override.is_file(), "user Hidden=true override must exist");
    let (after_path, after_entry) = store
        .read_entry("dev.nsh.sysapp")
        .expect("read after disable")
        .expect("user override shadows system entry");
    assert_eq!(after_path, user_override);
    assert!(!after_entry.enabled);

    // Disabling again when user Hidden=true override already exists must NOT delete it.
    store
        .disable("dev.nsh.sysapp")
        .expect("second disable preserves override");
    assert!(user_override.is_file());
    let (_, after_second) = store
        .read_entry("dev.nsh.sysapp")
        .expect("read after second disable")
        .expect("override still present");
    assert!(!after_second.enabled);

    // User-only entry (no matching system entry) is still deleted on disable.
    let user_only_path = store
        .enable("dev.nsh.useronly", "User Only", "/usr/bin/true", &[], false, None)
        .expect("enable user-only entry");
    assert!(user_only_path.is_file());
    store
        .disable("dev.nsh.useronly")
        .expect("disable user-only entry");
    assert!(!user_only_path.exists());
    assert!(
        store
            .read_entry("dev.nsh.useronly")
            .expect("read user-only")
            .is_none()
    );
}

#[test]
fn windows_prepare_entry_enforces_260_utf16_code_unit_limit() {
    // Prefix with spaces, quotes, and backslashes to exercise quoting expansion before length check.
    let exe = r"C:\Program Files\App\nsh.exe";
    let quoted_arg_prefix = r#"--flag="a\b""#;
    let base_cmd =
        format_windows_command(exe, &[quoted_arg_prefix.to_owned(), String::new()]).expect("base command");
    // Base command ends with ` ""`; replace final empty arg with a plain ASCII filler arg of exact length.
    let base_without_filler =
        format_windows_command(exe, &[quoted_arg_prefix.to_owned()]).expect("base without filler");
    let prefix_utf16 = base_without_filler.encode_utf16().count() + 1; // +1 for separating space
    assert!(base_cmd.encode_utf16().count() > prefix_utf16);

    let arg_259 = "x".repeat(259 - prefix_utf16);
    let (_, cmd_259) = prepare_windows_entry("dev.nsh.win259", exe, &[quoted_arg_prefix.to_owned(), arg_259])
        .expect("259 UTF-16 code units must succeed");
    assert_eq!(cmd_259.encode_utf16().count(), 259);

    let arg_260 = "x".repeat(260 - prefix_utf16);
    let (_, cmd_260) = prepare_windows_entry("dev.nsh.win260", exe, &[quoted_arg_prefix.to_owned(), arg_260])
        .expect("260 UTF-16 code units must succeed");
    assert_eq!(cmd_260.encode_utf16().count(), 260);

    let arg_261 = "x".repeat(261 - prefix_utf16);
    let err_261 = prepare_windows_entry("dev.nsh.win261", exe, &[quoted_arg_prefix.to_owned(), arg_261])
        .expect_err("261 UTF-16 code units must fail");
    assert_eq!(err_261.code(), "EINVAL");

    // Non-BMP character (`🚀`) occupies 2 UTF-16 code units (1 scalar value, 4 UTF-8 bytes).
    let bmp_260 = format!("{}🚀", "a".repeat(258 - prefix_utf16));
    let (_, cmd_non_bmp_260) =
        prepare_windows_entry("dev.nsh.win-nonbmp-260", exe, &[quoted_arg_prefix.to_owned(), bmp_260])
            .expect("258 ASCII + 1 surrogate pair = 260 UTF-16 units must succeed");
    assert_eq!(cmd_non_bmp_260.encode_utf16().count(), 260);

    let bmp_261 = format!("{}🚀", "a".repeat(259 - prefix_utf16));
    let err_non_bmp_261 =
        prepare_windows_entry("dev.nsh.win-nonbmp-261", exe, &[quoted_arg_prefix.to_owned(), bmp_261])
            .expect_err("259 ASCII + 1 surrogate pair = 261 UTF-16 units must fail");
    assert_eq!(err_non_bmp_261.code(), "EINVAL");
}

#[test]
fn macos_plist_keep_alive_and_strict_single_top_level_dict() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    // KeepAlive=true without RunAtLoad is effectively enabled.
    let keep_alive_true = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.keepalive-true</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>KeepAlive</key><true/>
</dict></plist>"#;
    let p_true = store.entry_path("dev.nsh.keepalive-true").expect("path");
    atomic_write(&p_true, keep_alive_true.as_bytes()).expect("write keep_alive_true");
    let (_, parsed_true) = store
        .read_entry("dev.nsh.keepalive-true")
        .expect("read keep_alive_true")
        .expect("present");
    assert!(!parsed_true.run_at_load);
    assert!(parsed_true.keep_alive);
    assert!(parsed_true.is_enabled());

    // Explicit <true></true> tag for KeepAlive.
    let keep_alive_explicit = keep_alive_true.replace("<true/>", "<true></true>");
    let parsed_explicit = parse_launch_agent_plist(&keep_alive_explicit).expect("explicit KeepAlive true");
    assert!(parsed_explicit.keep_alive);
    assert!(parsed_explicit.is_enabled());

    // KeepAlive=false without RunAtLoad is disabled.
    let keep_alive_false = keep_alive_true.replace("<true/>", "<false/>");
    let p_false = store.entry_path("dev.nsh.keepalive-false").expect("path");
    atomic_write(&p_false, keep_alive_false.as_bytes()).expect("write keep_alive_false");
    let (_, parsed_false) = store
        .read_entry("dev.nsh.keepalive-false")
        .expect("read keep_alive_false")
        .expect("present");
    assert!(!parsed_false.run_at_load);
    assert!(!parsed_false.keep_alive);
    assert!(!parsed_false.is_enabled());

    // KeepAlive dict with direct SuccessfulExit=false or SuccessfulExit=true implies initial launch.
    let ka_succ_false = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.ka-succ-false</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
</dict></plist>"#;
    let p_succ_false = store.entry_path("dev.nsh.ka-succ-false").expect("path");
    atomic_write(&p_succ_false, ka_succ_false.as_bytes()).expect("write ka_succ_false");
    let (_, parsed_succ_false) = store
        .read_entry("dev.nsh.ka-succ-false")
        .expect("read ka_succ_false")
        .expect("present");
    assert!(!parsed_succ_false.run_at_load);
    assert!(!parsed_succ_false.keep_alive);
    assert_eq!(parsed_succ_false.keep_alive_successful_exit, Some(false));
    assert!(parsed_succ_false.is_enabled());

    let ka_succ_true = ka_succ_false.replace("<false/>", "<true></true>");
    let p_succ_true = store.entry_path("dev.nsh.ka-succ-true").expect("path");
    atomic_write(&p_succ_true, ka_succ_true.as_bytes()).expect("write ka_succ_true");
    let (_, parsed_succ_true) = store
        .read_entry("dev.nsh.ka-succ-true")
        .expect("read ka_succ_true")
        .expect("present");
    assert!(!parsed_succ_true.run_at_load);
    assert!(!parsed_succ_true.keep_alive);
    assert_eq!(parsed_succ_true.keep_alive_successful_exit, Some(true));
    assert!(parsed_succ_true.is_enabled());

    // Nested KeepAlive / SuccessfulExit inside unrelated dicts or deeper sub-dicts stay isolated (disabled).
    let nested_isolated = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.nested-ka</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>EnvironmentVariables</key><dict><key>KeepAlive</key><true/><key>SuccessfulExit</key><true/></dict>
  <key>KeepAlive</key><dict><key>OtherJobEnabled</key><dict><key>SuccessfulExit</key><false/></dict></dict>
</dict></plist>"#;
    let parsed_nested = parse_launch_agent_plist(nested_isolated).expect("nested dicts valid");
    assert!(!parsed_nested.run_at_load);
    assert!(!parsed_nested.keep_alive);
    assert_eq!(parsed_nested.keep_alive_successful_exit, None);
    assert!(!parsed_nested.is_enabled());

    // Multiple top-level <dict> elements must be rejected.
    let multi_dict = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
  <dict>
    <key>Label</key><string>dev.nsh.example</string>
  </dict>
  <dict>
    <key>Program</key><string>/usr/bin/true</string>
    <key>RunAtLoad</key><true/>
  </dict>
</plist>"#;
    let p_multi = store.entry_path("dev.nsh.multi-dict").expect("path");
    atomic_write(&p_multi, multi_dict.as_bytes()).expect("write multi_dict");
    let err_multi = store
        .read_entry("dev.nsh.multi-dict")
        .expect_err("multiple top-level dicts must be rejected");
    assert_eq!(err_multi.code(), "EINVAL");

    // Non-dict top-level elements or extra siblings inside <plist> must be rejected.
    for bad_plist in [
        r#"<plist version="1.0"><array><dict><key>Label</key><string>a</string><key>Program</key><string>/bin/true</string></dict></array></plist>"#,
        r#"<plist version="1.0"><dict><key>Label</key><string>a</string><key>Program</key><string>/bin/true</string></dict><string>extra</string></plist>"#,
        r#"<plist version="1.0"><dict/><dict><key>Label</key><string>a</string><key>Program</key><string>/bin/true</string></dict></plist>"#,
        r#"<plist version="1.0"></plist>"#,
    ] {
        let err = parse_launch_agent_plist(bad_plist).expect_err("malformed top-level plist must fail");
        assert_eq!(err.code(), "EINVAL", "unexpected error for {bad_plist}");
    }
}

#[cfg(unix)]
#[test]
fn unix_atomic_write_enforces_0600_mode_under_permissive_umask() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD_ENV: &str = "NSH_AUTOSTART_UMASK_CHILD";
    if let Some(dir_os) = std::env::var_os(CHILD_ENV) {
        let dir = PathBuf::from(dir_os);
        let store = LaunchAgentStore::with_dir(&dir);

        // Fresh creation under umask 0002 must still produce mode 0600 (never group/world writable).
        let plist_path = store
            .enable("dev.nsh.umask", "/usr/bin/true", &[], false)
            .expect("create plist under umask 0002");
        let mode = std::fs::metadata(&plist_path)
            .expect("stat created plist")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode & 0o022, 0, "file must not be group/world writable, got {mode:#o}");
        assert_eq!(mode, 0o600, "expected 0600 mode, got {mode:#o}");

        // Overwriting a preexisting 0664 file must replace it with 0600.
        std::fs::set_permissions(&plist_path, std::fs::Permissions::from_mode(0o664)).expect("chmod 0664");
        store
            .enable("dev.nsh.umask", "/usr/bin/true", &["--updated".to_owned()], true)
            .expect("overwrite plist under umask 0002");
        let updated_mode = std::fs::metadata(&plist_path)
            .expect("stat overwritten plist")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(updated_mode & 0o022, 0);
        assert_eq!(updated_mode, 0o600);
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new("sh")
        .arg("-c")
        .arg("umask 0002 && exec \"$0\" \"$@\"")
        .arg(&exe)
        .arg("--exact")
        .arg("unix_atomic_write_enforces_0600_mode_under_permissive_umask")
        .env(CHILD_ENV, tmp.path())
        .output()
        .expect("spawn umask subprocess");
    assert!(
        output.status.success(),
        "umask subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn subprocess_test_does_not_recurse_under_non_utf8_tmpdir() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::time::{Duration, Instant};

    let base = tempfile::tempdir().expect("base tempdir");
    let non_utf8_tmp = base
        .path()
        .join(OsString::from_vec(b"tmpdir-\xfe\xff-nonutf8".to_vec()));
    std::fs::create_dir_all(&non_utf8_tmp).expect("create non-UTF-8 TMPDIR");

    let exe = std::env::current_exe().expect("current test binary");
    let mut child = std::process::Command::new(exe)
        .arg("--exact")
        .arg("atomic_write_preserves_preexisting_conflicting_temp_file")
        .env("TMPDIR", &non_utf8_tmp)
        .env_remove("NSH_AUTOSTART_ATOMIC_COLLISION_CHILD")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn test under non-UTF-8 TMPDIR");

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait child") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("subprocess timed out under non-UTF-8 TMPDIR (possible recursive spawning)");
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    let output = child.wait_with_output().expect("collect output");
    assert!(
        status.success(),
        "non-UTF-8 TMPDIR subprocess failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let remaining: Vec<_> = std::fs::read_dir(&non_utf8_tmp)
        .expect("read non-UTF-8 TMPDIR")
        .collect();
    assert!(
        remaining.is_empty(),
        "temporary files should be cleaned up under non-UTF-8 TMPDIR"
    );
}

#[test]
fn macos_plist_program_with_empty_or_custom_argv0_is_accepted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    // Valid Program + empty argv[0] (<string/>) is valid per launchd.plist(5).
    let prog_empty_argv0 = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.prog-empty-argv0</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>ProgramArguments</key><array><string/></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let p1 = store.entry_path("dev.nsh.prog-empty-argv0").expect("path");
    atomic_write(&p1, prog_empty_argv0.as_bytes()).expect("write prog_empty_argv0");
    let (_, parsed1) = store
        .read_entry("dev.nsh.prog-empty-argv0")
        .expect("valid Program with empty argv[0] must parse")
        .expect("present");
    assert_eq!(parsed1.program_arguments, vec![String::new()]);
    assert!(parsed1.is_enabled());

    // Valid Program + custom argv[0] preserves original ProgramArguments.
    let prog_custom_argv0 = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.prog-custom-argv0</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>ProgramArguments</key><array><string>custom-name</string><string>--flag</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let p2 = store.entry_path("dev.nsh.prog-custom-argv0").expect("path");
    atomic_write(&p2, prog_custom_argv0.as_bytes()).expect("write prog_custom_argv0");
    let (_, parsed2) = store
        .read_entry("dev.nsh.prog-custom-argv0")
        .expect("valid Program with custom argv[0] must parse")
        .expect("present");
    assert_eq!(parsed2.program_arguments, vec!["custom-name".to_owned(), "--flag".to_owned()]);

    // Program only (no ProgramArguments) falls back to [Program].
    let prog_only = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.prog-only</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let parsed3 = parse_launch_agent_plist(prog_only).expect("Program only must parse");
    assert_eq!(parsed3.program_arguments, vec!["/usr/bin/true".to_owned()]);

    // Missing Program with empty argv[0] must still fail with EINVAL.
    let no_prog_empty_argv0 = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.no-prog-empty-argv0</string>
  <key>ProgramArguments</key><array><string/></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let err = parse_launch_agent_plist(no_prog_empty_argv0)
        .expect_err("missing Program with empty argv[0] must fail");
    assert_eq!(err.code(), "EINVAL");

    // Relative Program (with or without ProgramArguments) and empty Program must fail with EINVAL.
    for (id, xml) in [
        (
            "dev.nsh.rel-prog-empty-argv0",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.rel-prog-empty-argv0</string>
  <key>Program</key><string>relative-helper</string>
  <key>ProgramArguments</key><array><string/></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.rel-prog-only",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.rel-prog-only</string>
  <key>Program</key><string>relative-helper</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.empty-prog-tag",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.empty-prog-tag</string>
  <key>Program</key><string/>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
    ] {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write relative program plist");
        let err = store
            .read_entry(id)
            .expect_err("relative or empty Program must fail");
        assert_eq!(err.code(), "EINVAL", "unexpected error for {id}");
    }

    // Omitted Program with relative ProgramArguments[0] remains valid per launchd.plist(5).
    let rel_argv0 = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.rel-argv0</string>
  <key>ProgramArguments</key><array><string>my-helper</string><string>--flag</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let p_rel = store.entry_path("dev.nsh.rel-argv0").expect("path");
    atomic_write(&p_rel, rel_argv0.as_bytes()).expect("write rel_argv0");
    let (_, parsed_rel) = store
        .read_entry("dev.nsh.rel-argv0")
        .expect("omitted Program with relative ProgramArguments[0] must parse")
        .expect("present");
    assert_eq!(parsed_rel.program_arguments, vec!["my-helper".to_owned(), "--flag".to_owned()]);
}

#[test]
fn macos_plist_rejects_non_string_elements_in_program_arguments() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    for (idx, bad_array_body) in [
        "<integer>1</integer><string>/usr/bin/true</string>",
        "<string>/usr/bin/true</string><true/>",
        "<string>/usr/bin/true</string><false></false>",
        "<string>/usr/bin/true</string><array><string>nested</string></array>",
        "<string>/usr/bin/true</string><dict><key>k</key><string>v</string></dict>",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("dev.nsh.bad-arg-{idx}");
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{id}</string>\n  <key>ProgramArguments</key><array>{bad_array_body}</array>\n  <key>RunAtLoad</key><true/>\n</dict></plist>\n"
        );
        let path = store.entry_path(&id).expect("entry path");
        atomic_write(&path, xml.as_bytes()).expect("write bad plist");
        let err = store
            .read_entry(&id)
            .expect_err("non-string element inside ProgramArguments must fail");
        assert_eq!(err.code(), "EINVAL", "unexpected error for {bad_array_body}");
    }

    // Non-array ProgramArguments values must be rejected even when Program is present.
    for (idx, bad_container) in [
        "<string>--background</string>",
        "<integer>1</integer>",
        "<dict/>",
        "<true/>",
        "<string/>",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("dev.nsh.bad-pa-container-{idx}");
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{id}</string>\n  <key>Program</key><string>/usr/bin/true</string>\n  <key>ProgramArguments</key>{bad_container}\n  <key>RunAtLoad</key><true/>\n</dict></plist>\n"
        );
        let path = store.entry_path(&id).expect("entry path");
        atomic_write(&path, xml.as_bytes()).expect("write bad container plist");
        let err = store
            .read_entry(&id)
            .expect_err("non-array ProgramArguments container must fail");
        assert_eq!(err.code(), "EINVAL", "unexpected error for {bad_container}");
    }

    // Valid string array with non-first empty <string/> is preserved intact.
    let valid_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.valid-empty-arg</string>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string><string/><string>--end</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let valid_path = store.entry_path("dev.nsh.valid-empty-arg").expect("path");
    atomic_write(&valid_path, valid_xml.as_bytes()).expect("write valid plist");
    let (_, parsed) = store
        .read_entry("dev.nsh.valid-empty-arg")
        .expect("valid string array with empty arg must parse")
        .expect("present");
    assert_eq!(
        parsed.program_arguments,
        vec!["/usr/bin/true".to_owned(), String::new(), "--end".to_owned()]
    );
}

#[test]
fn xdg_enotdir_user_autostart_falls_through_to_system_dirs() {
    let user_cfg = tempfile::tempdir().expect("user cfg");
    let sys_cfg = tempfile::tempdir().expect("sys cfg");

    // Create a regular file at `<user_cfg>/autostart` so user entry lookup triggers ENOTDIR.
    std::fs::write(user_cfg.path().join("autostart"), b"not-a-directory")
        .expect("write regular file at user autostart");

    let sys_autostart = sys_cfg.path().join("autostart");
    std::fs::create_dir_all(&sys_autostart).expect("create sys autostart dir");
    let sys_entry_path = sys_autostart.join("dev.nsh.enotdir.desktop");
    let content =
        format_desktop_entry("SysFallback", "/usr/bin/true", &[], false, None).expect("format sys desktop");
    std::fs::write(&sys_entry_path, content).expect("write sys desktop");

    let store = AutostartStore::with_xdg_dirs(user_cfg.path(), vec![sys_cfg.path().to_path_buf()]);
    let (found_path, parsed) = store
        .read_entry("dev.nsh.enotdir")
        .expect("ENOTDIR on user autostart must fall through to XDG_CONFIG_DIRS")
        .expect("system entry must be found");
    assert_eq!(found_path, sys_entry_path);
    assert!(parsed.enabled);

    // While system entry exists, disable must attempt to write a user Hidden=true override and fail.
    let err_with_sys = store
        .disable("dev.nsh.enotdir")
        .expect_err("disable must fail when system entry exists and user override cannot be written");
    assert_ne!(err_with_sys.code(), "EINVAL");

    std::fs::remove_file(&sys_entry_path).expect("remove sys desktop");
    assert!(
        store
            .read_entry("dev.nsh.enotdir")
            .expect("missing system entry after ENOTDIR user path returns None")
            .is_none()
    );

    // Without a system entry, disable is idempotent even when `<user_cfg>/autostart` is a regular file.
    store
        .disable("dev.nsh.enotdir")
        .expect("first disable succeeds when user autostart is ENOTDIR and no system entry exists");
    store
        .disable("dev.nsh.enotdir")
        .expect("second disable stays idempotent");
    assert_eq!(
        std::fs::read(user_cfg.path().join("autostart")).expect("read preexisting regular file"),
        b"not-a-directory"
    );
}

#[test]
fn consecutive_dots_in_id_are_allowed_while_traversal_remains_rejected() {
    assert_eq!(validate_id("dev..helper").expect("dev..helper valid"), "dev..helper");

    let dir = tempfile::tempdir().expect("tempdir");
    let xdg = AutostartStore::with_xdg_config_home(dir.path().join("xdg"));
    let xdg_path = xdg
        .enable("dev..helper", "DotHelper", "/usr/bin/true", &[], false, None)
        .expect("xdg enable dev..helper");
    assert!(xdg_path.is_file());
    assert!(xdg.read_entry("dev..helper").expect("xdg read").is_some());
    xdg.disable("dev..helper").expect("xdg disable");
    assert!(!xdg_path.exists());

    let mac = LaunchAgentStore::with_dir(dir.path().join("agents"));
    let mac_path = mac
        .enable("dev..helper", "/usr/bin/true", &[], false)
        .expect("mac enable dev..helper");
    assert!(mac_path.is_file());
    assert!(mac.read_entry("dev..helper").expect("mac read").is_some());
    mac.disable("dev..helper").expect("mac disable");
    assert!(!mac_path.exists());

    let (win_id, _) =
        prepare_windows_entry("dev..helper", r"C:\App\helper.exe", &[]).expect("win prepare dev..helper");
    assert_eq!(win_id, "dev..helper");

    for bad in [".", "..", "../helper", "a/b", r"a\b"] {
        let err = validate_id(bad).expect_err("traversal or separator id must be rejected");
        assert_eq!(err.code(), "EINVAL", "unexpected error for `{bad}`");
    }
}

#[test]
fn windows_executable_rejects_double_quotes_while_args_allow_them() {
    for bad_exe in [r#""C:\Program Files\App\app.exe""#, r#"C:\Program "Bad"\app.exe"#] {
        let err = prepare_windows_entry("dev.nsh.win-quote", bad_exe, &[])
            .expect_err("double quote in Windows executable must be rejected");
        assert_eq!(err.code(), "EINVAL", "unexpected error for `{bad_exe}`");
    }

    let (_, cmd) = prepare_windows_entry(
        "dev.nsh.win-quote-ok",
        r"C:\Program Files\App\app.exe",
        &[r#"--msg="hello""#.to_owned()],
    )
    .expect("unquoted executable with spaces and quoted arg must succeed");
    assert_eq!(cmd, r#""C:\Program Files\App\app.exe" "--msg=\"hello\"""#);
}

#[test]
fn macos_plist_disabled_flag_overrides_launch_conditions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    let cases = [
        (
            "dev.nsh.dis-ral",
            "<key>RunAtLoad</key><true/><key>Disabled</key><true/>",
            true,
            false,
        ),
        (
            "dev.nsh.dis-ka",
            "<key>KeepAlive</key><true/><key>Disabled</key><true></true>",
            true,
            false,
        ),
        (
            "dev.nsh.dis-succ",
            "<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict><key>Disabled</key><true/>",
            true,
            false,
        ),
        (
            "dev.nsh.dis-false",
            "<key>RunAtLoad</key><true/><key>Disabled</key><false/>",
            false,
            true,
        ),
        (
            "dev.nsh.dis-false-explicit",
            "<key>RunAtLoad</key><true/><key>Disabled</key><false></false>",
            false,
            true,
        ),
        ("dev.nsh.dis-default", "<key>RunAtLoad</key><true/>", false, true),
        (
            "dev.nsh.dis-nested",
            "<key>RunAtLoad</key><true/><key>EnvironmentVariables</key><dict><key>Disabled</key><true/></dict>",
            false,
            true,
        ),
    ];

    for (id, body, expected_disabled, expected_enabled) in cases {
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{id}</string>\n  <key>Program</key><string>/usr/bin/true</string>\n  {body}\n</dict></plist>\n"
        );
        let path = store.entry_path(id).expect("entry path");
        atomic_write(&path, xml.as_bytes()).expect("write plist");
        let (_, parsed) = store.read_entry(id).expect("read plist").expect("plist present");
        assert_eq!(parsed.disabled, expected_disabled, "disabled mismatch for {id}");
        assert_eq!(parsed.is_enabled(), expected_enabled, "is_enabled mismatch for {id}");
    }
}

#[test]
fn invalid_utf8_entry_content_maps_to_parse_einval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let xdg_store = AutostartStore::with_xdg_config_home(dir.path().join("xdg"));
    let xdg_path = xdg_store.entry_path("dev.nsh.badutf8").expect("xdg path");
    atomic_write(&xdg_path, b"[Desktop Entry]\nName=\xff\xfe\n").expect("write invalid utf8 desktop");
    let xdg_err = xdg_store
        .read_entry("dev.nsh.badutf8")
        .expect_err("invalid UTF-8 desktop entry must fail");
    assert!(matches!(xdg_err, libautostart::AutostartError::Parse(_)));
    assert_eq!(xdg_err.code(), "EINVAL");

    let mac_store = LaunchAgentStore::with_dir(dir.path().join("agents"));
    let mac_path = mac_store.entry_path("dev.nsh.badutf8").expect("mac path");
    atomic_write(&mac_path, b"<plist>\xff</plist>").expect("write invalid utf8 plist");
    let mac_err = mac_store
        .read_entry("dev.nsh.badutf8")
        .expect_err("invalid UTF-8 plist entry must fail");
    assert!(matches!(mac_err, libautostart::AutostartError::Parse(_)));
    assert_eq!(mac_err.code(), "EINVAL");
}

#[test]
fn xdg_rejects_equals_in_executable_while_allowing_equals_in_args() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bad_bin_dir = dir.path().join("example=v2").join("bin");
    std::fs::create_dir_all(&bad_bin_dir).expect("create dir with equals");
    let bad_exe = bad_bin_dir.join("helper");
    std::fs::write(&bad_exe, b"#!/bin/sh\nexit 0\n").expect("write helper");

    let store = AutostartStore::with_xdg_config_home(dir.path().join("xdg"));
    let target = store.entry_path("dev.nsh.eq").expect("entry path");

    let err = store
        .enable(
            "dev.nsh.eq",
            "EqualsApp",
            bad_exe.to_str().expect("utf8 path"),
            &[],
            false,
            None,
        )
        .expect_err("executable containing `=` must be rejected");
    assert_eq!(err.code(), "EINVAL");
    assert!(!target.exists(), "rejected enable must not create desktop file");

    // Valid executable with `=` in ordinary args succeeds and round-trips.
    let args = vec!["--profile=default".to_owned(), "KEY=VALUE".to_owned()];
    let written = store
        .enable("dev.nsh.eq", "EqualsApp", "/usr/bin/true", &args, false, None)
        .expect("args containing `=` must succeed");
    let original_bytes = std::fs::read(&written).expect("read written desktop file");
    let (_, parsed) = store
        .read_entry("dev.nsh.eq")
        .expect("read back")
        .expect("present");
    assert_eq!(parsed.exec_args[0], "/usr/bin/true");
    assert_eq!(&parsed.exec_args[1..], args.as_slice());

    // Rejected enable with `=` in executable must not overwrite preexisting valid entry.
    let err_overwrite = store
        .enable(
            "dev.nsh.eq",
            "EqualsApp",
            bad_exe.to_str().expect("utf8 path"),
            &[],
            false,
            None,
        )
        .expect_err("overwrite with `=` in executable must fail");
    assert_eq!(err_overwrite.code(), "EINVAL");
    assert_eq!(std::fs::read(&written).expect("preexisting entry preserved"), original_bytes);
}

#[test]
fn windows_startup_approved_payload_parser_handles_enabled_disabled_and_unknown_marks() {
    use libautostart::is_windows_startup_approved;

    assert!(is_windows_startup_approved(None));
    assert!(is_windows_startup_approved(Some(&[])));
    assert!(is_windows_startup_approved(Some(&[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])));
    assert!(is_windows_startup_approved(Some(&[0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])));
    assert!(!is_windows_startup_approved(Some(&[0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])));
    assert!(!is_windows_startup_approved(Some(&[0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])));
    assert!(!is_windows_startup_approved(Some(&[0x03])));
}

#[test]
fn macos_launchctl_print_disabled_parser_and_override_merging() {
    use libautostart::parse_launchctl_disabled_override;

    let sample = r#"disabled services = {
	"com.apple.Siri.agent" => disabled
	"dev.nsh.legacy-off" => true
	"dev.nsh.legacy-on" => false
	"dev.nsh.modern-off" => disabled
	"dev.nsh.modern-on" => enabled
	"dev.nsh.modern-off.extra" => enabled
}
"#;
    assert_eq!(parse_launchctl_disabled_override(sample, "dev.nsh.legacy-off"), Some(true));
    assert_eq!(parse_launchctl_disabled_override(sample, "dev.nsh.legacy-on"), Some(false));
    assert_eq!(parse_launchctl_disabled_override(sample, "dev.nsh.modern-off"), Some(true));
    assert_eq!(parse_launchctl_disabled_override(sample, "dev.nsh.modern-on"), Some(false));
    assert_eq!(parse_launchctl_disabled_override(sample, "dev.nsh.absent"), None);

    let active_plist = parse_launch_agent_plist(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.modern-off</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
    )
    .expect("parse active plist");
    assert!(active_plist.is_enabled_with_override(None));
    assert!(!active_plist.is_enabled_with_override(Some(true)));
    assert!(active_plist.is_enabled_with_override(Some(false)));

    let disabled_plist = parse_launch_agent_plist(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.modern-on</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
  <key>Disabled</key><true/>
</dict></plist>"#,
    )
    .expect("parse disabled plist");
    assert!(!disabled_plist.is_enabled_with_override(None));
    assert!(disabled_plist.is_enabled_with_override(Some(false)));
    assert!(!disabled_plist.is_enabled_with_override(Some(true)));
}

#[test]
fn xdg_rejects_non_application_types_while_allowing_application_and_minimal_hidden() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    let link_path = store.entry_path("dev.nsh.link").expect("link path");
    atomic_write(
        &link_path,
        b"[Desktop Entry]\nType=Link\nName=Example\nURL=https://example.org/\nExec=/usr/bin/true\n",
    )
    .expect("write Link desktop");
    assert_eq!(
        store
            .read_entry("dev.nsh.link")
            .expect_err("Type=Link must fail")
            .code(),
        "EINVAL"
    );

    let dir_path = store.entry_path("dev.nsh.dir").expect("dir path");
    atomic_write(
        &dir_path,
        b"[Desktop Entry]\nType=Directory\nName=Example\nExec=/usr/bin/true\n",
    )
    .expect("write Directory desktop");
    assert_eq!(
        store
            .read_entry("dev.nsh.dir")
            .expect_err("Type=Directory must fail")
            .code(),
        "EINVAL"
    );

    let missing_type_path = store.entry_path("dev.nsh.no-type").expect("no-type path");
    atomic_write(&missing_type_path, b"[Desktop Entry]\nName=Example\nExec=/usr/bin/true\n")
        .expect("write missing Type desktop");
    assert_eq!(
        store
            .read_entry("dev.nsh.no-type")
            .expect_err("missing Type must fail")
            .code(),
        "EINVAL"
    );

    let app_path = store.entry_path("dev.nsh.app").expect("app path");
    atomic_write(
        &app_path,
        b"[Desktop Entry]\nType=Application\nName=Example\nExec=/usr/bin/true\n",
    )
    .expect("write Application desktop");
    let (_, app) = store
        .read_entry("dev.nsh.app")
        .expect("Type=Application succeeds")
        .expect("present");
    assert!(app.enabled);

    let hidden_path = store.entry_path("dev.nsh.min-hidden").expect("hidden path");
    atomic_write(&hidden_path, b"[Desktop Entry]\nHidden=true\n").expect("write minimal hidden");
    let (_, hidden) = store
        .read_entry("dev.nsh.min-hidden")
        .expect("minimal Hidden=true still succeeds")
        .expect("present");
    assert!(!hidden.enabled);
}

#[test]
fn macos_plist_rejects_bare_text_cdata_in_program_arguments_and_dangling_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    // Bare text inside ProgramArguments <array> must be rejected.
    let bare_text = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.bare-text</string>
  <key>ProgramArguments</key>
  <array><string>/usr/bin/true</string>--background</array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let p_text = store.entry_path("dev.nsh.bare-text").expect("path");
    atomic_write(&p_text, bare_text.as_bytes()).expect("write bare_text");
    assert_eq!(
        store
            .read_entry("dev.nsh.bare-text")
            .expect_err("bare text in ProgramArguments array must fail")
            .code(),
        "EINVAL"
    );

    // Bare CDATA inside ProgramArguments <array> must be rejected.
    let bare_cdata = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.bare-cdata</string>
  <key>ProgramArguments</key>
  <array><string>/usr/bin/true</string><![CDATA[--background]]></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let p_cdata = store.entry_path("dev.nsh.bare-cdata").expect("path");
    atomic_write(&p_cdata, bare_cdata.as_bytes()).expect("write bare_cdata");
    assert_eq!(
        store
            .read_entry("dev.nsh.bare-cdata")
            .expect_err("bare CDATA in ProgramArguments array must fail")
            .code(),
        "EINVAL"
    );

    // Indentation, <string/>, and <string><![CDATA[--background]]></string> remain valid.
    let valid_ws_cdata = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.valid-cdata</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/bin/true</string>
    <string/>
    <string><![CDATA[--background]]></string>
  </array>
  <key>WatchPaths</key>
  <array>
    <string>/tmp</string>
  </array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let p_valid = store.entry_path("dev.nsh.valid-cdata").expect("path");
    atomic_write(&p_valid, valid_ws_cdata.as_bytes()).expect("write valid_ws_cdata");
    let (_, parsed_valid) = store
        .read_entry("dev.nsh.valid-cdata")
        .expect("valid whitespace + CDATA inside <string> must parse")
        .expect("present");
    assert_eq!(
        parsed_valid.program_arguments,
        vec![
            "/usr/bin/true".to_owned(),
            String::new(),
            "--background".to_owned(),
        ]
    );
    assert!(parsed_valid.is_enabled());

    // Dangling top-level ProgramArguments key at </dict> must fail.
    let dangling_end = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.incomplete</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
  <key>ProgramArguments</key>
</dict></plist>"#;
    let p_dangling = store.entry_path("dev.nsh.incomplete").expect("path");
    atomic_write(&p_dangling, dangling_end.as_bytes()).expect("write dangling_end");
    assert_eq!(
        store
            .read_entry("dev.nsh.incomplete")
            .expect_err("dangling key before </dict> must fail")
            .code(),
        "EINVAL"
    );

    // Consecutive unpaired <key> elements in top-level dict must also fail.
    let consecutive_keys = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.consecutive</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>ProgramArguments</key>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    assert_eq!(
        parse_launch_agent_plist(consecutive_keys)
            .expect_err("unpaired consecutive top-level keys must fail")
            .code(),
        "EINVAL"
    );

    // Nested elements inside <string> or <key> must fail with EINVAL.
    for (id, xml) in [
        (
            "dev.nsh.nested-empty-str",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.nested-empty-str</string>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string><string>before<string/>after</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.nested-full-str",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.nested-full-str</string>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string><string>before<string>inner</string>after</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.nested-key",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Lab<key/>el</key><string>dev.nsh.nested-key</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
    ] {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write nested element plist");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("nested element inside string/key must fail")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    // XML comments inside <string> remain valid.
    let comment_in_string = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.comment-str</string>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string><string>hel<!-- note -->lo</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let parsed_comment = parse_launch_agent_plist(comment_in_string).expect("XML comment in string valid");
    assert_eq!(
        parsed_comment.program_arguments,
        vec!["/usr/bin/true".to_owned(), "hello".to_owned()]
    );
}

#[test]
fn xdg_dbus_activatable_allows_missing_exec_while_validating_present_exec() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    // DBusActivatable=true without Exec is valid per FreeDesktop Desktop Entry Spec.
    let p_true = store.entry_path("org.example.dbus-true").expect("path");
    atomic_write(
        &p_true,
        b"[Desktop Entry]\nType=Application\nName=DBus Helper\nDBusActivatable=true\n",
    )
    .expect("write dbus-true");
    let (_, parsed_true) = store
        .read_entry("org.example.dbus-true")
        .expect("DBusActivatable=true without Exec must parse")
        .expect("present");
    assert!(parsed_true.dbus_activatable);
    assert!(parsed_true.exec_args.is_empty());
    assert!(parsed_true.enabled);

    // DBusActivatable=false or omitted without Exec must still fail with EINVAL.
    for (id, body) in [
        (
            "org.example.dbus-false",
            b"[Desktop Entry]\nType=Application\nName=DBus False\nDBusActivatable=false\n".as_slice(),
        ),
        (
            "org.example.dbus-omitted",
            b"[Desktop Entry]\nType=Application\nName=DBus Omitted\n".as_slice(),
        ),
        (
            "org.example.dbus-bad-exec",
            b"[Desktop Entry]\nType=Application\nName=DBus Bad Exec\nDBusActivatable=true\nExec=\n"
                .as_slice(),
        ),
    ] {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, body).expect("write desktop");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("missing/invalid Exec must fail")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    // DBusActivatable=true with valid fallback Exec preserves its arguments.
    let p_with_exec = store.entry_path("org.example.dbus-exec").expect("path");
    atomic_write(
        &p_with_exec,
        b"[Desktop Entry]\nType=Application\nName=DBus Fallback\nDBusActivatable=true\nExec=/usr/bin/true --dbus\n",
    )
    .expect("write dbus-exec");
    let (_, parsed_exec) = store
        .read_entry("org.example.dbus-exec")
        .expect("DBusActivatable=true with Exec must parse")
        .expect("present");
    assert!(parsed_exec.dbus_activatable);
    assert_eq!(parsed_exec.exec_args, vec!["/usr/bin/true".to_owned(), "--dbus".to_owned()]);
}

#[test]
fn xdg_exec_validates_percent_field_codes_and_roundtrips_escaped_percent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    // Unknown field codes (%Z) and trailing bare % must fail with EINVAL.
    for (id, exec_line) in [
        ("dev.nsh.pct-unknown", "/usr/bin/true %Z"),
        ("dev.nsh.pct-trailing", "/usr/bin/true %"),
    ] {
        let path = store.entry_path(id).expect("path");
        atomic_write(
            &path,
            format!("[Desktop Entry]\nType=Application\nName=Pct\nExec={exec_line}\n").as_bytes(),
        )
        .expect("write invalid pct desktop");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("unknown or trailing % field code must fail")
                .code(),
            "EINVAL",
            "unexpected error for `{exec_line}`"
        );
    }

    // Escaped %%Z decodes to literal %Z; valid standard and deprecated spec field codes parse cleanly.
    let ok_path = store.entry_path("dev.nsh.pct-valid").expect("path");
    atomic_write(
        &ok_path,
        b"[Desktop Entry]\nType=Application\nName=PctOk\nExec=/usr/bin/true %%Z %f %U %k %d\n",
    )
    .expect("write valid pct desktop");
    let (_, parsed_ok) = store
        .read_entry("dev.nsh.pct-valid")
        .expect("valid field codes and %% must parse")
        .expect("present");
    assert_eq!(
        parsed_ok.exec_args,
        vec![
            "/usr/bin/true".to_owned(),
            "%Z".to_owned(),
            "%f".to_owned(),
            "%U".to_owned(),
            "%k".to_owned(),
            "%d".to_owned(),
        ]
    );

    // Formatter escapes literal `%` so arbitrary `%Z` in args round-trips without error.
    let formatted =
        format_desktop_entry("PctRoundtrip", "/usr/bin/true", &["--fmt=%Z/100%".to_owned()], false, None)
            .expect("format literal percent");
    let parsed_rt = parse_desktop_entry(&formatted).expect("round-trip literal percent");
    assert_eq!(
        parsed_rt.exec_args,
        vec!["/usr/bin/true".to_owned(), "--fmt=%Z/100%".to_owned()]
    );
}

#[test]
fn macos_plist_keep_alive_path_state_evaluates_existence_and_respects_disabled() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path().join("agents"));
    let existing_file = dir.path().join("present.flag");
    std::fs::write(&existing_file, b"ok").expect("write existing flag");
    let missing_file = dir.path().join("absent.flag");

    let write_and_read = |id: &str, path: &std::path::Path, expected_xml: &str, extra: &str| {
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{id}</string>\n  <key>Program</key><string>/usr/bin/true</string>\n  <key>KeepAlive</key><dict><key>PathState</key><dict><key>{}</key>{expected_xml}</dict></dict>\n  {extra}\n</dict></plist>\n",
            path.display()
        );
        let p = store.entry_path(id).expect("entry path");
        atomic_write(&p, xml.as_bytes()).expect("write plist");
        store.read_entry(id).expect("read plist").expect("present").1
    };

    // Existing path with true -> enabled; existing path with false -> disabled.
    let present_true = write_and_read("dev.nsh.ps-present-true", &existing_file, "<true/>", "");
    assert!(present_true.is_enabled());
    assert!(!present_true.is_enabled_with_override(Some(true)));

    let present_false = write_and_read("dev.nsh.ps-present-false", &existing_file, "<false/>", "");
    assert!(!present_false.is_enabled());

    // Missing path with false -> enabled; missing path with true -> disabled.
    let absent_false = write_and_read("dev.nsh.ps-absent-false", &missing_file, "<false></false>", "");
    assert!(absent_false.is_enabled());

    let absent_true = write_and_read("dev.nsh.ps-absent-true", &missing_file, "<true/>", "");
    assert!(!absent_true.is_enabled());

    // Explicit Disabled=true still overrides satisfied PathState.
    let disabled_ps =
        write_and_read("dev.nsh.ps-disabled", &existing_file, "<true/>", "<key>Disabled</key><true/>");
    assert!(!disabled_ps.is_enabled());
    assert!(disabled_ps.is_enabled_with_override(Some(false)));
}

#[test]
fn macos_plist_rejects_orphan_top_level_values_and_non_string_program() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    // Orphan values without keys in top-level <dict> must fail with EINVAL.
    for (idx, orphan) in ["<false/>", "<string>extra</string>", "<array/>", "<dict/>"]
        .into_iter()
        .enumerate()
    {
        let id = format!("dev.nsh.orphan-{idx}");
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{id}</string>\n  <key>Program</key><string>/usr/bin/true</string>\n  <key>RunAtLoad</key><true/>\n  {orphan}\n</dict></plist>\n"
        );
        let path = store.entry_path(&id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write orphan plist");
        assert_eq!(
            store
                .read_entry(&id)
                .expect_err("orphan top-level value must fail")
                .code(),
            "EINVAL",
            "unexpected error for orphan `{orphan}`"
        );
    }

    // Properly paired unknown keys and nested dicts remain valid.
    let valid_unknown = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.paired-unknown</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>CustomFlag</key><false/>
  <key>CustomDict</key><dict><key>a</key><string>b</string></dict>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let parsed_unknown = parse_launch_agent_plist(valid_unknown).expect("paired unknown keys valid");
    assert!(parsed_unknown.is_enabled());

    // Non-string Program values must fail even when valid ProgramArguments are also present.
    for (idx, bad_prog) in [
        "<integer>1</integer>",
        "<true/>",
        "<array><string>/usr/bin/true</string></array>",
        "<array/>",
        "<dict/>",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("dev.nsh.bad-prog-{idx}");
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{id}</string>\n  <key>Program</key>{bad_prog}\n  <key>ProgramArguments</key><array><string>/usr/bin/true</string></array>\n  <key>RunAtLoad</key><true/>\n</dict></plist>\n"
        );
        let path = store.entry_path(&id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write bad prog plist");
        assert_eq!(
            store
                .read_entry(&id)
                .expect_err("non-string Program value must fail")
                .code(),
            "EINVAL",
            "unexpected error for Program `{bad_prog}`"
        );
    }
}

#[test]
fn xdg_parse_exec_rejects_equals_in_executable_while_allowing_args_with_equals() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    for (id, exec_line) in [
        ("dev.nsh.parse-eq-env", "MODE=background /usr/bin/true"),
        ("dev.nsh.parse-eq-quoted", "\"/opt/app=v2/helper\""),
    ] {
        let path = store.entry_path(id).expect("path");
        atomic_write(
            &path,
            format!("[Desktop Entry]\nType=Application\nName=InvalidExec\nExec={exec_line}\n").as_bytes(),
        )
        .expect("write invalid exec desktop");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("Exec executable containing `=` must fail")
                .code(),
            "EINVAL",
            "unexpected error for `{exec_line}`"
        );
    }

    for (id, exec_line, expected_args) in [
        (
            "dev.nsh.parse-eq-arg1",
            "/usr/bin/env MODE=background /usr/bin/true",
            vec![
                "/usr/bin/env".to_owned(),
                "MODE=background".to_owned(),
                "/usr/bin/true".to_owned(),
            ],
        ),
        (
            "dev.nsh.parse-eq-arg2",
            "/usr/bin/true --profile=default",
            vec!["/usr/bin/true".to_owned(), "--profile=default".to_owned()],
        ),
    ] {
        let path = store.entry_path(id).expect("path");
        atomic_write(
            &path,
            format!("[Desktop Entry]\nType=Application\nName=ValidExec\nExec={exec_line}\n").as_bytes(),
        )
        .expect("write valid exec desktop");
        let (_, parsed) = store
            .read_entry(id)
            .expect("valid Exec with `=` in args must parse")
            .expect("present");
        assert_eq!(parsed.exec_args, expected_args);
        assert!(parsed.enabled);
    }
}

#[test]
fn xdg_parse_exec_rejects_unescaped_quotes_attached_suffix_and_nul_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    // Unquoted arg containing unescaped quote and quoted arg followed immediately by non-whitespace.
    for (id, raw) in [
        (
            "dev.nsh.unclosed-mid-quote",
            b"[Desktop Entry]\nType=Application\nName=Example\nExec=/usr/bin/echo --message=\"unfinished\n"
                .as_slice(),
        ),
        (
            "dev.nsh.quoted-suffix",
            b"[Desktop Entry]\nType=Application\nName=Example\nExec=\"/usr/bin/echo\"suffix\n".as_slice(),
        ),
        (
            "dev.nsh.nul-only-exec",
            b"[Desktop Entry]\nType=Application\nName=Example\nExec=\x00\n".as_slice(),
        ),
        (
            "dev.nsh.nul-in-exe",
            b"[Desktop Entry]\nType=Application\nName=Example\nExec=/usr/bin/\x00true\n".as_slice(),
        ),
        (
            "dev.nsh.nul-in-arg",
            b"[Desktop Entry]\nType=Application\nName=Example\nExec=/usr/bin/true arg\x00tail\n".as_slice(),
        ),
    ] {
        let path = store.entry_path(id).expect("entry path");
        atomic_write(&path, raw).expect("write bad exec desktop");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("malformed Exec quoting or NUL must fail")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    // Properly escaped quotes, full quoted args, tabs, and non-initial empty args round-trip cleanly.
    let valid_args = vec![
        "--message=\"quoted\"".to_owned(),
        "with\ttab".to_owned(),
        String::new(),
        "two words".to_owned(),
    ];
    let formatted = format_desktop_entry("ValidQuotes", "/usr/bin/echo", &valid_args, false, None)
        .expect("format valid args");
    let parsed = parse_desktop_entry(&formatted).expect("round-trip valid args");
    assert_eq!(parsed.exec_args[0], "/usr/bin/echo");
    assert_eq!(&parsed.exec_args[1..], valid_args.as_slice());

    // Unquoted argument with escaped `\"` remains accepted.
    let escaped_unquoted = parse_desktop_entry(
        "[Desktop Entry]\nType=Application\nName=Escaped\nExec=/usr/bin/echo --msg=\\\"ok\\\"\n",
    )
    .expect("escaped quote in unquoted arg valid");
    assert_eq!(
        escaped_unquoted.exec_args,
        vec!["/usr/bin/echo".to_owned(), "--msg=\"ok\"".to_owned()]
    );
}

#[test]
fn macos_plist_rejects_bare_dict_text_and_forbidden_xml10_chars_on_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    // Bare text and bare CDATA directly inside top-level <dict> must fail with EINVAL.
    for (id, xml) in [
        (
            "dev.nsh.dict-bare-text",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.dict-bare-text</string>
  <key>Program</key>unexpected<string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dict-bare-cdata",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.dict-bare-cdata</string>
  <key>Program</key><![CDATA[unexpected]]><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.xml10-charref-01",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.xml10-charref-01</string>
  <key>ProgramArguments</key><array><string>/usr/bin/echo</string><string>left&#x1;right</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.xml10-charref-0b",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.xml10-charref-0b</string>
  <key>ProgramArguments</key><array><string>/usr/bin/echo</string><string>left&#xB;right</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.xml10-charref-fffe",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.xml10-charref-fffe</string>
  <key>ProgramArguments</key><array><string>/usr/bin/echo</string><string>left&#xFFFE;right</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.xml10-raw-cdata",
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>dev.nsh.xml10-raw-cdata</string>\n  <key>ProgramArguments</key><array><string>/usr/bin/echo</string><string><![CDATA[bad\u{0001}char]]></string></array>\n  <key>RunAtLoad</key><true/>\n</dict></plist>",
        ),
    ] {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write malformed plist");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("bare top-level dict text or forbidden XML 1.0 char must fail")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    // Valid indentation, <integer> values, &#x9; tab, CJK, non-BMP, and valid CDATA remain accepted.
    let valid_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n  <dict>\n    <key>Label</key>\n    <string>dev.nsh.valid-xml10-read</string>\n    <key>ThrottleInterval</key>\n    <integer>30</integer>\n    <key>ProgramArguments</key>\n    <array>\n      <string>/usr/bin/echo</string>\n      <string>tab&#x9;中文🚀</string>\n      <string><![CDATA[raw &amp; ok]]></string>\n    </array>\n    <key>RunAtLoad</key>\n    <true/>\n  </dict>\n</plist>\n";
    let valid_path = store.entry_path("dev.nsh.valid-xml10-read").expect("path");
    atomic_write(&valid_path, valid_xml.as_bytes()).expect("write valid plist");
    let (_, parsed) = store
        .read_entry("dev.nsh.valid-xml10-read")
        .expect("valid XML 1.0 plist must parse")
        .expect("present");
    assert!(parsed.is_enabled());
    assert_eq!(
        parsed.program_arguments,
        vec![
            "/usr/bin/echo".to_owned(),
            "tab\t中文🚀".to_owned(),
            "raw &amp; ok".to_owned(),
        ]
    );
}

#[cfg(unix)]
#[test]
fn macos_plist_path_state_false_does_not_match_unsearchable_directory() {
    use std::os::unix::fs::PermissionsExt;

    struct RestorePerm(PathBuf);
    impl Drop for RestorePerm {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let locked = dir.path().join("locked");
    std::fs::create_dir_all(&locked).expect("create locked dir");
    let flag_file = locked.join("secret.flag");
    std::fs::write(&flag_file, b"present").expect("write secret flag");

    let store = LaunchAgentStore::with_dir(dir.path().join("agents"));
    let plist_path = store.entry_path("dev.nsh.ps-eacces").expect("path");
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>dev.nsh.ps-eacces</string>\n  <key>Program</key><string>/usr/bin/true</string>\n  <key>KeepAlive</key><dict><key>PathState</key><dict><key>{}</key><false/></dict></dict>\n</dict></plist>\n",
        flag_file.display()
    );
    atomic_write(&plist_path, xml.as_bytes()).expect("write plist");

    let _restore = RestorePerm(locked.clone());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let (_, parsed) = store
        .read_entry("dev.nsh.ps-eacces")
        .expect("read plist")
        .expect("present");
    if !rustix::process::geteuid().is_root() {
        assert!(
            !parsed.is_enabled(),
            "EACCES on PathState=false must not report file as nonexistent"
        );
    }

    // Restore permissions: file exists -> PathState=false stays false.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).expect("chmod 700");
    assert!(!parsed.is_enabled());

    // Remove file -> confirmed absent -> PathState=false becomes true.
    std::fs::remove_file(&flag_file).expect("remove flag file");
    assert!(parsed.is_enabled());
}

#[test]
fn macos_plist_rejects_root_boolean_text_and_nested_dict_pairing_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    let malformed_cases = [
        (
            "dev.nsh.root-text",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">junk<dict>
  <key>Label</key><string>dev.nsh.root-text</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.root-cdata",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><![CDATA[junk]]><dict>
  <key>Label</key><string>dev.nsh.root-cdata</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.outer-text",
            r#"junk<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.outer-text</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.bool-text",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.bool-text</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true>invalid</true>
</dict></plist>"#,
        ),
        (
            "dev.nsh.bool-cdata",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.bool-cdata</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><false><![CDATA[bad]]></false>
</dict></plist>"#,
        ),
        (
            "dev.nsh.ka-dangling-key",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.ka-dangling-key</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>KeepAlive</key><dict>
    <key>SuccessfulExit</key><false/>
    <key>PathState</key>
  </dict>
</dict></plist>"#,
        ),
        (
            "dev.nsh.ka-consecutive-keys",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.ka-consecutive-keys</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>KeepAlive</key><dict>
    <key>PathState</key>
    <key>SuccessfulExit</key><false/>
  </dict>
</dict></plist>"#,
        ),
        (
            "dev.nsh.ka-orphan-val",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.ka-orphan-val</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>KeepAlive</key><dict><false/></dict>
</dict></plist>"#,
        ),
        (
            "dev.nsh.ps-dangling-key",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.ps-dangling-key</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>KeepAlive</key><dict>
    <key>PathState</key><dict><key>/tmp/a</key><true/><key>/tmp/b</key></dict>
  </dict>
</dict></plist>"#,
        ),
        (
            "dev.nsh.ps-orphan-val",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.ps-orphan-val</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>KeepAlive</key><dict>
    <key>PathState</key><dict><true/></dict>
  </dict>
</dict></plist>"#,
        ),
    ];

    for (id, xml) in malformed_cases {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write malformed plist");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("malformed root/bool text or nested dict pairing must fail")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    // Valid control: multiple PathState entries + SuccessfulExit=false + <true></true> + <integer> + CDATA.
    let flag_a = dir.path().join("a.flag");
    std::fs::write(&flag_a, b"ok").expect("write a.flag");
    let flag_b = dir.path().join("b.flag");
    let valid_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n  <dict>\n    <key>Label</key><string>dev.nsh.valid-nested</string>\n    <key>Program</key><string><![CDATA[/usr/bin/true]]></string>\n    <key>ThrottleInterval</key><integer>30</integer>\n    <key>RunAtLoad</key><true></true>\n    <key>KeepAlive</key>\n    <dict>\n      <key>SuccessfulExit</key><false/>\n      <key>PathState</key>\n      <dict>\n        <key>{}</key><true/>\n        <key>{}</key><false/>\n      </dict>\n    </dict>\n  </dict>\n</plist>\n",
        flag_a.display(),
        flag_b.display()
    );
    let parsed = parse_launch_agent_plist(&valid_xml).expect("valid nested plist must parse");
    assert!(parsed.is_enabled());
    assert_eq!(parsed.keep_alive_successful_exit, Some(false));
    assert_eq!(parsed.keep_alive_path_state.len(), 2);
}

#[test]
fn xdg_rejects_unquoted_single_quote_while_preserving_double_quoted_and_escaped_single_quote() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    let bad_path = store.entry_path("dev.nsh.unquoted-sq").expect("path");
    atomic_write(
        &bad_path,
        b"[Desktop Entry]\nType=Application\nName=Example\nExec=/usr/bin/echo 'unfinished\n",
    )
    .expect("write bad single-quote desktop");
    assert_eq!(
        store
            .read_entry("dev.nsh.unquoted-sq")
            .expect_err("unquoted single quote in Exec must fail")
            .code(),
        "EINVAL"
    );

    // Double-quoted single quote round-trips via enable + read_entry.
    let args = vec!["don't".to_owned()];
    store
        .enable("dev.nsh.valid-sq", "SingleQuoteApp", "/usr/bin/echo", &args, false, None)
        .expect("enable with single quote in arg");
    let (_, parsed) = store
        .read_entry("dev.nsh.valid-sq")
        .expect("read back single quote")
        .expect("present");
    assert!(parsed.enabled);
    assert_eq!(parsed.exec_args, vec!["/usr/bin/echo".to_owned(), "don't".to_owned()]);

    // Escaped `\'` in unquoted arg remains valid.
    let escaped =
        parse_desktop_entry("[Desktop Entry]\nType=Application\nName=EscSq\nExec=/usr/bin/echo don\\'t\n")
            .expect("escaped single quote valid");
    assert_eq!(escaped.exec_args, vec!["/usr/bin/echo".to_owned(), "don't".to_owned()]);
}

#[test]
fn xdg_rejects_relative_executable_with_slash_while_allowing_absolute_and_bare_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let helper = bin_dir.join("helper");
    std::fs::write(&helper, b"#!/bin/sh\nexit 0\n").expect("write helper");

    let store = AutostartStore::with_xdg_config_home(dir.path().join("xdg"));
    let target = store.entry_path("dev.nsh.relslash").expect("entry path");

    for bad_rel in ["./bin/helper", "bin/helper"] {
        let err = store
            .enable("dev.nsh.relslash", "RelSlash", bad_rel, &[], false, None)
            .expect_err("relative executable path containing `/` must fail");
        assert_eq!(err.code(), "EINVAL", "unexpected error for `{bad_rel}`");
        assert!(!target.exists());
    }

    // Absolute path succeeds.
    let abs_str = helper.to_str().expect("utf8 path");
    store
        .enable("dev.nsh.relslash", "RelSlash", abs_str, &[], false, None)
        .expect("absolute path succeeds");
    let before_bytes = std::fs::read(&target).expect("read existing entry");

    // Failed relative enable must not overwrite existing valid entry.
    assert_eq!(
        store
            .enable("dev.nsh.relslash", "RelSlash", "./bin/helper", &[], false, None)
            .expect_err("relative overwrite must fail")
            .code(),
        "EINVAL"
    );
    assert_eq!(std::fs::read(&target).expect("existing preserved"), before_bytes);

    // Bare program name (resolved via PATH) succeeds.
    store
        .enable("dev.nsh.barename", "BareName", "helper", &["--ok".to_owned()], false, None)
        .expect("bare PATH program name succeeds");
    let (_, parsed) = store
        .read_entry("dev.nsh.barename")
        .expect("read barename")
        .expect("present");
    assert_eq!(parsed.exec_args, vec!["helper".to_owned(), "--ok".to_owned()]);

    // Reading preexisting files with relative Exec executables containing `/` must also fail.
    for (id, exec_line) in [
        ("dev.nsh.read-rel1", "./bin/helper"),
        ("dev.nsh.read-rel2", "bin/helper --flag"),
    ] {
        let p = store.entry_path(id).expect("path");
        atomic_write(
            &p,
            format!("[Desktop Entry]\nType=Application\nName=RelRead\nExec={exec_line}\n").as_bytes(),
        )
        .expect("write rel desktop");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("reading relative Exec containing `/` must fail")
                .code(),
            "EINVAL",
            "unexpected error for `{exec_line}`"
        );
    }

    // Relative paths in non-first Exec arguments remain valid.
    let rel_args_path = store.entry_path("dev.nsh.read-rel-args").expect("path");
    atomic_write(
        &rel_args_path,
        b"[Desktop Entry]\nType=Application\nName=RelArgs\nExec=/usr/bin/true ./config.json dir/file\n",
    )
    .expect("write rel args desktop");
    let (_, parsed_rel_args) = store
        .read_entry("dev.nsh.read-rel-args")
        .expect("relative paths in Exec args must parse")
        .expect("present");
    assert_eq!(
        parsed_rel_args.exec_args,
        vec![
            "/usr/bin/true".to_owned(),
            "./config.json".to_owned(),
            "dir/file".to_owned(),
        ]
    );
}

#[test]
fn flatpak_sandbox_detection_helper_checks_marker_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join(".flatpak-info");
    assert!(!libautostart::is_flatpak_sandbox_at(&marker));
    std::fs::write(&marker, b"[Application]\nname=dev.nsh.demo\n").expect("write marker");
    assert!(libautostart::is_flatpak_sandbox_at(&marker));

    #[cfg(target_os = "linux")]
    assert_eq!(libautostart::is_supported(), AutostartStore::from_env().is_ok());
}

#[test]
fn macos_plist_validates_integer_and_real_elements() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    for (id, numeric_entry) in [
        ("dev.nsh.int-bad", "<key>ThrottleInterval</key><integer>not-a-number</integer>"),
        ("dev.nsh.int-empty-tag", "<key>ThrottleInterval</key><integer/>"),
        ("dev.nsh.int-empty-pair", "<key>ThrottleInterval</key><integer></integer>"),
        ("dev.nsh.int-float", "<key>ThrottleInterval</key><integer>12.5</integer>"),
        ("dev.nsh.int-bad-hex", "<key>ThrottleInterval</key><integer>0x</integer>"),
        (
            "dev.nsh.int-u64-overflow",
            "<key>ThrottleInterval</key><integer>18446744073709551616</integer>",
        ),
        (
            "dev.nsh.int-i64-underflow",
            "<key>ThrottleInterval</key><integer>-9223372036854775809</integer>",
        ),
        (
            "dev.nsh.int-hex-overflow",
            "<key>ThrottleInterval</key><integer>0x10000000000000000</integer>",
        ),
        ("dev.nsh.real-bad", "<key>Nice</key><real>not-a-float</real>"),
        ("dev.nsh.real-empty", "<key>Nice</key><real/>"),
        ("dev.nsh.date-bad", "<key>Timestamp</key><date>not-a-date</date>"),
        ("dev.nsh.date-empty", "<key>Timestamp</key><date/>"),
        ("dev.nsh.date-non-leap", "<key>Timestamp</key><date>2025-02-29T00:00:00Z</date>"),
        (
            "dev.nsh.date-bad-month",
            "<key>Timestamp</key><date>2026-13-01T00:00:00Z</date>",
        ),
        ("dev.nsh.data-bad-chars", "<key>Blob</key><data>not!base64!</data>"),
        ("dev.nsh.data-bad-len", "<key>Blob</key><data>ABC</data>"),
    ] {
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{id}</string>\n  <key>Program</key><string>/usr/bin/true</string>\n  {numeric_entry}\n  <key>RunAtLoad</key><true/>\n</dict></plist>\n"
        );
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write invalid scalar plist");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("invalid numeric/date/data element must fail")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    let valid_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.num-valid</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>ThrottleInterval</key><integer> 30 </integer>
  <key>MinI64</key><integer>-9223372036854775808</integer>
  <key>MaxU64</key><integer>18446744073709551615</integer>
  <key>MaxHex</key><integer>0xFFFFFFFFFFFFFFFF</integer>
  <key>Weight</key><real>1.5</real>
  <key>Timestamp</key><date>2026-01-01T00:00:00Z</date>
  <key>LeapDate</key><date>2024-02-29T23:59:59Z</date>
  <key>Blob</key><data>AQID</data>
  <key>EmptyBlob</key><data/>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let valid_path = store.entry_path("dev.nsh.num-valid").expect("path");
    atomic_write(&valid_path, valid_xml.as_bytes()).expect("write valid numeric plist");
    let (_, parsed) = store
        .read_entry("dev.nsh.num-valid")
        .expect("valid numeric plist must parse")
        .expect("present");
    assert!(parsed.is_enabled());
}

#[test]
fn snap_sandbox_detection_matches_executable_inside_snap_only() {
    use std::ffi::OsStr;
    use std::path::Path;

    assert!(libautostart::is_snap_sandbox_for(
        Some(OsStr::new("/snap/demo/123")),
        Path::new("/snap/demo/123/bin/demo")
    ));
    assert!(!libautostart::is_snap_sandbox_for(
        Some(OsStr::new("/snap/demo/123")),
        Path::new("/usr/bin/host-app")
    ));
    assert!(!libautostart::is_snap_sandbox_for(
        Some(OsStr::new("")),
        Path::new("/snap/demo/123/bin/demo")
    ));
    assert!(!libautostart::is_snap_sandbox_for(None, Path::new("/snap/demo/123/bin/demo")));
}

#[test]
fn xdg_accepts_glib_numeric_booleans_and_rejects_invalid_digits() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path());

    for (id, raw_bool, expected_enabled) in [
        ("dev.nsh.bool-0", "0", false),
        ("dev.nsh.bool-1", "1", true),
        ("dev.nsh.bool-false", "false", false),
        ("dev.nsh.bool-true", "true", true),
    ] {
        let path = store.entry_path(id).expect("path");
        atomic_write(
            &path,
            format!(
                "[Desktop Entry]\nType=Application\nName=BoolTest\nExec=/usr/bin/true\nX-GNOME-Autostart-enabled={raw_bool}\n"
            )
            .as_bytes(),
        )
        .expect("write bool desktop");
        let (_, parsed) = store
            .read_entry(id)
            .expect("valid GLib boolean must parse")
            .expect("present");
        assert_eq!(parsed.enabled, expected_enabled, "mismatch for `{raw_bool}`");
    }

    let invalid_path = store.entry_path("dev.nsh.bool-2").expect("path");
    atomic_write(
        &invalid_path,
        b"[Desktop Entry]\nType=Application\nName=BoolTest\nExec=/usr/bin/true\nX-GNOME-Autostart-enabled=2\n",
    )
    .expect("write invalid bool desktop");
    assert_eq!(
        store
            .read_entry("dev.nsh.bool-2")
            .expect_err("X-GNOME-Autostart-enabled=2 must fail")
            .code(),
        "EINVAL"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn xdg_config_dirs_env_only_falls_back_to_etc_xdg_when_unset_or_empty() {
    const MODE_ENV: &str = "NSH_AUTOSTART_XDG_DIRS_MODE";

    if let Some(mode_os) = std::env::var_os(MODE_ENV) {
        let store = AutostartStore::from_env().expect("from_env");
        if mode_os == "unset" || mode_os == "empty" {
            assert_eq!(store.xdg_config_dirs(), &[PathBuf::from("/etc/xdg")]);
        } else if mode_os == "all-relative" {
            assert!(
                store.xdg_config_dirs().is_empty(),
                "all-relative XDG_CONFIG_DIRS must yield empty list, got {:?}",
                store.xdg_config_dirs()
            );
        } else if mode_os == "mixed" {
            assert_eq!(store.xdg_config_dirs(), &[PathBuf::from("/custom/xdg")]);
        } else {
            panic!("unknown mode: {mode_os:?}");
        }
        return;
    }

    let xdg_home = tempfile::tempdir().expect("xdg_home tempdir");
    let exe = std::env::current_exe().expect("current test binary");

    for (mode, dirs_env) in [
        ("unset", None),
        ("empty", Some("")),
        ("all-relative", Some("relative-a:relative-b")),
        ("mixed", Some("relative-a:/custom/xdg:relative-b")),
    ] {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--exact")
            .arg("xdg_config_dirs_env_only_falls_back_to_etc_xdg_when_unset_or_empty")
            .env(MODE_ENV, mode)
            .env("XDG_CONFIG_HOME", xdg_home.path());
        match dirs_env {
            Some(val) => {
                cmd.env("XDG_CONFIG_DIRS", val);
            },
            None => {
                cmd.env_remove("XDG_CONFIG_DIRS");
            },
        }
        let output = cmd.output().expect("spawn xdg_config_dirs subprocess");
        assert!(
            output.status.success(),
            "xdg_config_dirs subprocess failed for mode={mode}:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn macos_plist_rejects_duplicate_program_arguments_empty_label_and_bad_xml_attributes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    let bad_cases = [
        // Duplicate ProgramArguments arrays (non-empty + non-empty, non-empty + empty, non-empty + <array/>, <array/> + non-empty).
        (
            "dev.nsh.dup-pa-both",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.dup-pa-both</string>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string></array>
  <key>ProgramArguments</key><array><string>/usr/bin/false</string><string>--flag</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dup-pa-empty",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.dup-pa-empty</string>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string></array>
  <key>ProgramArguments</key><array></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dup-pa-selfclose",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.dup-pa-selfclose</string>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string></array>
  <key>ProgramArguments</key><array/>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dup-pa-first-selfclose",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.dup-pa-first-selfclose</string>
  <key>ProgramArguments</key><array/>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        // Empty Label representations: <string/>, <string></string>, <string><![CDATA[]]></string>.
        (
            "dev.nsh.empty-label-self",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string/>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.empty-label-pair",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string></string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.empty-label-cdata",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string><![CDATA[]]></string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        // Malformed XML attributes: missing `=`, unquoted value, duplicate attribute, bad entity, XML 1.0 forbidden char.
        (
            "dev.nsh.attr-broken",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.attr-broken</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true broken/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.attr-unquoted",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.attr-unquoted</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true value=unquoted/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.attr-duplicate",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0" version="1.0"><dict>
  <key>Label</key><string>dev.nsh.attr-duplicate</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.attr-bad-entity",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="&bogus;"><dict>
  <key>Label</key><string>dev.nsh.attr-bad-entity</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.attr-xml10-ctrl",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="&#x1;"><dict>
  <key>Label</key><string>dev.nsh.attr-xml10-ctrl</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
    ];

    for (id, xml) in bad_cases {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write malformed plist");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("duplicate ProgramArguments, empty Label, or malformed XML attr must fail")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    // Valid control: single top-level ProgramArguments + nested dict ProgramArguments + non-empty CDATA Label + valid plist version="1.0".
    let valid_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string><![CDATA[dev.nsh.valid-r12]]></string>
  <key>ProgramArguments</key><array><string>/usr/bin/true</string></array>
  <key>EnvironmentVariables</key><dict>
    <key>ProgramArguments</key><array><string>ignored-nested</string></array>
  </dict>
  <key>RunAtLoad</key><true/>
</dict></plist>"#;
    let valid_path = store.entry_path("dev.nsh.valid-r12").expect("path");
    atomic_write(&valid_path, valid_xml.as_bytes()).expect("write valid plist");
    let (_, parsed) = store
        .read_entry("dev.nsh.valid-r12")
        .expect("valid plist must parse")
        .expect("present");
    assert_eq!(parsed.label, "dev.nsh.valid-r12");
    assert_eq!(parsed.program_arguments, vec!["/usr/bin/true".to_owned()]);
    assert!(parsed.is_enabled());
}

#[test]
fn macos_plist_rejects_duplicate_empty_label_attr_lt_misplaced_decl_and_html_entities() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    let bad_cases = [
        // Duplicate top-level Label overwritten by empty <string/>, <string></string>, or <string><![CDATA[]]></string>.
        (
            "dev.nsh.dup-label-self",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.original</string>
  <key>Label</key><string/>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dup-label-pair",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.original</string>
  <key>Label</key><string></string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dup-label-cdata",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.original</string>
  <key>Label</key><string><![CDATA[]]></string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        // Duplicate top-level Label overwritten by non-string values.
        (
            "dev.nsh.dup-label-false",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.original</string>
  <key>Label</key><false/>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dup-label-integer",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.original</string>
  <key>Label</key><integer>1</integer>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dup-label-array",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.original</string>
  <key>Label</key><array/>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.dup-label-dict",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.original</string>
  <key>Label</key><dict/>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        // Unescaped `<` inside XML attribute value.
        (
            "dev.nsh.attr-raw-lt",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.attr-raw-lt</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true value="a<b"/>
</dict></plist>"#,
        ),
        // Misplaced or duplicate XML declaration.
        (
            "dev.nsh.decl-in-key",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-in-key</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>Run<?xml version="1.0"?>AtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-duplicate",
            r#"<?xml version="1.0" encoding="UTF-8"?><?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-duplicate</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-after-root",
            r#"<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-after-root</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist><?xml version="1.0" encoding="UTF-8"?>"#,
        ),
        (
            "dev.nsh.decl-after-comment",
            r#"<!-- leading --><?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-after-comment</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        // HTML5-only entities (not XML predefined entities) must be rejected in text and attributes.
        (
            "dev.nsh.html-sol-text",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.html-sol-text</string>
  <key>Program</key><string>&sol;usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.html-nbsp-text",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.html-nbsp-text</string>
  <key>ProgramArguments</key><array><string>/usr/bin/echo</string><string>a&nbsp;b</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.html-sol-attr",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="&sol;"><dict>
  <key>Label</key><string>dev.nsh.html-sol-attr</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
    ];

    for (id, xml) in bad_cases {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write malformed plist");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("malformed plist must fail with EINVAL")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    // Valid controls: nested empty Label, escaped `&lt;` and `&#60;` in attributes,
    // comment inside key, normal PI, no XML decl, and XML predefined + numeric char entities.
    let valid_controls = [
        (
            "dev.nsh.valid-nested-label-and-attrs",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.valid-nested-label-and-attrs</string>
  <key>EnvironmentVariables</key><dict><key>Label</key><string/></dict>
  <key>Program</key><string>&#47;usr&#x2F;bin/true</string>
  <key>Run<!-- ok -->AtLoad</key><true a="x&lt;y" b="x&#60;y"/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.valid-no-decl-and-entities",
            r#"<?pi ok?><plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.valid-no-decl-and-entities</string>
  <key>ProgramArguments</key><array><string>/usr/bin/echo</string><string>&amp;&lt;&gt;</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
    ];
    for (id, xml) in valid_controls {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write valid plist");
        let (_, parsed) = store
            .read_entry(id)
            .expect("valid control plist must parse")
            .expect("present");
        assert_eq!(parsed.label, id);
        assert!(parsed.is_enabled());
    }
}

#[test]
fn macos_plist_validates_xml_decl_and_doctype_and_nested_non_string_label() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    let bad_cases = [
        // Malformed XML declarations.
        (
            "dev.nsh.decl-empty",
            r#"<?xml?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-empty</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-missing-version",
            r#"<?xml encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-missing-version</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-unquoted-version",
            r#"<?xml version=1.0?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-unquoted-version</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-dup-version",
            r#"<?xml version="1.0" version="1.0"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-dup-version</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-wrong-order",
            r#"<?xml version="1.0" standalone="yes" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-wrong-order</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-bad-standalone",
            r#"<?xml version="1.0" standalone="maybe"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-bad-standalone</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-unknown-attr",
            r#"<?xml version="1.0" foo="bar"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-unknown-attr</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-bad-version",
            r#"<?xml version="2.0"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-bad-version</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-bad-encoding",
            r#"<?xml version="1.0" encoding="123-bad"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-bad-encoding</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.decl-trailing-slash",
            r#"<?xml version="1.0" /?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.decl-trailing-slash</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        // Misplaced or duplicate DOCTYPE declarations.
        (
            "dev.nsh.doctype-in-key",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.doctype-in-key</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>Run<!DOCTYPE plist>AtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.doctype-in-string",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.doctype-in-string</string>
  <key>Program</key><string>/usr/bin/<!DOCTYPE plist>true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.doctype-duplicate",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.doctype-duplicate</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.doctype-after-root",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.doctype-after-root</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>
<!DOCTYPE plist>"#,
        ),
    ];

    for (id, xml) in bad_cases {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write malformed plist");
        assert_eq!(
            store
                .read_entry(id)
                .expect_err("malformed plist must fail with EINVAL")
                .code(),
            "EINVAL",
            "unexpected error for {id}"
        );
    }

    // Valid controls: generated Apple DOCTYPE, valid UTF-8 & standalone declarations,
    // no declaration, processing instruction, comment inside key, and nested non-string Label.
    let generated = format_launch_agent_plist("dev.nsh.valid-generated-doctype", "/usr/bin/true", &[], false)
        .expect("format plist");
    let valid_controls = [
        ("dev.nsh.valid-generated-doctype", generated.as_str()),
        (
            "dev.nsh.valid-decl-standalone",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.valid-decl-standalone</string>
  <key>EnvironmentVariables</key><dict><key>Label</key><false/></dict>
  <key>Program</key><string>/usr/bin/true</string>
  <key>Run<!-- ok -->AtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.valid-single-quote-decl",
            r#"<?xml version='1.0' standalone='yes'?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.valid-single-quote-decl</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
        (
            "dev.nsh.valid-no-decl-pi",
            r#"<?pi ok?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.valid-no-decl-pi</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
        ),
    ];

    for (id, xml) in valid_controls {
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, xml.as_bytes()).expect("write valid plist");
        let (_, parsed) = store
            .read_entry(id)
            .expect("valid control plist must parse")
            .expect("present");
        assert_eq!(parsed.label, id);
        assert!(parsed.is_enabled());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn appimage_executable_resolution_logic() {
    use std::ffi::OsStr;
    use std::path::Path;

    use libautostart::resolve_appimage_executable;

    let mounted = Path::new("/tmp/.mount_MyAppXXXXXX/usr/bin/myapp");
    let appdir = OsStr::new("/tmp/.mount_MyAppXXXXXX");
    let persistent = OsStr::new("/opt/apps/MyApp.AppImage");

    // Inside APPDIR with valid absolute APPIMAGE -> resolves to APPIMAGE.
    assert_eq!(
        resolve_appimage_executable(mounted, Some(appdir), Some(persistent))
            .expect("should resolve to persistent APPIMAGE"),
        PathBuf::from("/opt/apps/MyApp.AppImage")
    );

    // Inside APPDIR without APPIMAGE or with empty/relative APPIMAGE -> UNAVAILABLE.
    assert_eq!(
        resolve_appimage_executable(mounted, Some(appdir), None)
            .expect_err("missing APPIMAGE must fail")
            .code(),
        ERR_FEATURE_UNAVAILABLE_ON_PLATFORM
    );
    assert_eq!(
        resolve_appimage_executable(mounted, Some(appdir), Some(OsStr::new("")))
            .expect_err("empty APPIMAGE must fail")
            .code(),
        ERR_FEATURE_UNAVAILABLE_ON_PLATFORM
    );
    assert_eq!(
        resolve_appimage_executable(mounted, Some(appdir), Some(OsStr::new("relative/MyApp.AppImage")))
            .expect_err("relative APPIMAGE must fail")
            .code(),
        ERR_FEATURE_UNAVAILABLE_ON_PLATFORM
    );

    // Outside APPDIR (including sibling prefix) inheriting APPDIR + APPIMAGE -> keeps exe unchanged.
    let outside = Path::new("/usr/bin/other-app");
    assert_eq!(
        resolve_appimage_executable(outside, Some(appdir), Some(persistent))
            .expect("outside app must keep own path"),
        outside
    );
    let sibling_prefix = Path::new("/tmp/.mount_MyAppXXXXXX2/usr/bin/myapp");
    assert_eq!(
        resolve_appimage_executable(sibling_prefix, Some(appdir), Some(persistent))
            .expect("sibling prefix must not match APPDIR"),
        sibling_prefix
    );
}

#[test]
fn xdg_systemd_skip_parsing_and_session_evaluation() {
    use libautostart::{is_systemd_xdg_autostart_active_for, parse_systemd_autostart_target_state};

    let dir = tempfile::tempdir().expect("tempdir");
    let store = AutostartStore::with_xdg_config_home(dir.path().join("xdg"));

    // Create a real executable helper inside temp bin dir and pass via PATH so this test works
    // identically across Linux (including NixOS), macOS, and Windows.
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let real_exe = bin_dir.join("real-helper");
    std::fs::write(&real_exe, "#!/bin/sh\nexit 0\n").expect("write real helper");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&real_exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let path_env = Some(bin_dir.as_os_str());

    let skip_cases = [
        ("dev.nsh.skip-true", "X-systemd-skip=true\n", true),
        ("dev.nsh.skip-one", "X-systemd-skip=1\n", true),
        ("dev.nsh.skip-yes", "X-systemd-skip=yes\n", true),
        ("dev.nsh.skip-yes-upper", "X-systemd-skip=YES\n", true),
        ("dev.nsh.skip-on", "X-systemd-skip=on\n", true),
        ("dev.nsh.skip-false", "X-systemd-skip=false\n", false),
        ("dev.nsh.skip-zero", "X-systemd-skip=0\n", false),
        ("dev.nsh.skip-no", "X-systemd-skip=no\n", false),
        ("dev.nsh.skip-no-mixed", "X-systemd-skip=No\n", false),
        ("dev.nsh.skip-off", "X-systemd-skip=off\n", false),
        ("dev.nsh.skip-omitted", "", false),
    ];

    for (id, extra, expected_skip) in skip_cases {
        let content = format!(
            "[Desktop Entry]\nType=Application\nName={id}\nExec=real-helper\nX-GNOME-Autostart-enabled=true\n{extra}"
        );
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, content.as_bytes()).expect("write desktop entry");
        let (_, parsed) = store.read_entry(id).expect("read").expect("present");
        assert_eq!(parsed.systemd_skip, expected_skip, "systemd_skip for {id}");
        assert!(parsed.is_enabled_for(&["GNOME"], path_env));
        assert!(parsed.is_enabled_for_session(&["GNOME"], path_env, false));
        assert_eq!(
            parsed.is_enabled_for_session(&["GNOME"], path_env, true),
            !expected_skip,
            "systemd session enabled state for {id}"
        );
    }

    // X-GNOME-Autostart-Phase follows systemd >= 254 generator semantics in systemd sessions:
    // removes GNOME from OnlyShowIn and adds GNOME to NotShowIn, leaving non-GNOME desktops enabled.
    for (id, phase_line) in [
        ("dev.nsh.phase-init", "X-GNOME-Autostart-Phase=Initialization\n"),
        ("dev.nsh.phase-empty", "X-GNOME-Autostart-Phase=\n"),
    ] {
        let content = format!(
            "[Desktop Entry]\nType=Application\nName={id}\nExec=real-helper\nX-GNOME-Autostart-enabled=true\n{phase_line}"
        );
        let path = store.entry_path(id).expect("path");
        atomic_write(&path, content.as_bytes()).expect("write phase entry");
        let (_, parsed) = store.read_entry(id).expect("read").expect("present");
        assert!(parsed.gnome_autostart_phase.is_some());
        assert!(parsed.is_enabled_for(&["GNOME"], path_env));
        assert!(parsed.is_enabled_for_session(&["GNOME"], path_env, false));
        assert!(!parsed.is_enabled_for_session(&["GNOME"], path_env, true));
        assert!(!parsed.is_enabled_for_session(&["ubuntu", "GNOME"], path_env, true));
        assert!(parsed.is_enabled_for_session(&["KDE"], path_env, true));
        assert!(parsed.is_enabled_for_session(&[], path_env, true));
    }

    // OnlyShowIn=GNOME;KDE; + X-GNOME-Autostart-Phase: KDE remains enabled, GNOME and XFCE disabled.
    let phase_gnome_kde = "[Desktop Entry]\nType=Application\nName=PhaseGnomeKde\nExec=real-helper\nOnlyShowIn=GNOME;KDE;\nX-GNOME-Autostart-Phase=Initialization\n";
    let phase_gk_path = store.entry_path("dev.nsh.phase-gnome-kde").expect("path");
    atomic_write(&phase_gk_path, phase_gnome_kde.as_bytes()).expect("write phase gnome+kde");
    let (_, parsed_gk) = store
        .read_entry("dev.nsh.phase-gnome-kde")
        .expect("read")
        .expect("present");
    assert!(parsed_gk.is_enabled_for_session(&["GNOME"], path_env, false));
    assert!(!parsed_gk.is_enabled_for_session(&["GNOME"], path_env, true));
    assert!(!parsed_gk.is_enabled_for_session(&["XFCE"], path_env, true));
    assert!(!parsed_gk.is_enabled_for_session(&[], path_env, true));
    assert!(parsed_gk.is_enabled_for_session(&["KDE"], path_env, true));

    // OnlyShowIn=GNOME; + X-GNOME-Autostart-Phase: filtering GNOME leaves empty OnlyShowIn -> always disabled in systemd.
    let phase_gnome_only = "[Desktop Entry]\nType=Application\nName=PhaseGnomeOnly\nExec=real-helper\nOnlyShowIn=GNOME;\nX-GNOME-Autostart-Phase=Initialization\n";
    let phase_go_path = store.entry_path("dev.nsh.phase-gnome-only").expect("path");
    atomic_write(&phase_go_path, phase_gnome_only.as_bytes()).expect("write phase gnome only");
    let (_, parsed_go) = store
        .read_entry("dev.nsh.phase-gnome-only")
        .expect("read")
        .expect("present");
    assert!(parsed_go.is_enabled_for_session(&["GNOME"], path_env, false));
    assert!(!parsed_go.is_enabled_for_session(&["GNOME"], path_env, true));
    assert!(!parsed_go.is_enabled_for_session(&["KDE"], path_env, true));
    assert!(!parsed_go.is_enabled_for_session(&[], path_env, true));

    // Nonexistent Exec binary is disabled in systemd sessions, while non-systemd desktop evaluation
    // continues to allow pre-registered entries when TryExec is omitted.
    let missing_exec = "[Desktop Entry]\nType=Application\nName=Future\nExec=/nonexistent/nsh-future-app\nX-GNOME-Autostart-enabled=true\n";
    let missing_path = store.entry_path("dev.nsh.missing-exec").expect("path");
    atomic_write(&missing_path, missing_exec.as_bytes()).expect("write missing exec");
    let (_, parsed_missing) = store
        .read_entry("dev.nsh.missing-exec")
        .expect("read")
        .expect("present");
    assert!(parsed_missing.is_enabled_for(&["GNOME"], path_env));
    assert!(parsed_missing.is_enabled_for_session(&["GNOME"], path_env, false));
    assert!(!parsed_missing.is_enabled_for_session(&["GNOME"], path_env, true));

    // DBusActivatable=true without Exec is enabled in non-systemd sessions, disabled in systemd sessions.
    let dbus_only = "[Desktop Entry]\nType=Application\nName=DBus Only\nDBusActivatable=true\nX-GNOME-Autostart-enabled=true\n";
    let dbus_with_exec = "[Desktop Entry]\nType=Application\nName=DBus Exec\nDBusActivatable=true\nExec=real-helper\nX-GNOME-Autostart-enabled=true\n";
    let dbus_only_path = store.entry_path("dev.nsh.dbus-only").expect("path");
    atomic_write(&dbus_only_path, dbus_only.as_bytes()).expect("write dbus only");
    let (_, parsed_dbus_only) = store
        .read_entry("dev.nsh.dbus-only")
        .expect("read")
        .expect("present");
    assert!(parsed_dbus_only.dbus_activatable);
    assert!(parsed_dbus_only.exec_args.is_empty());
    assert!(parsed_dbus_only.is_enabled_for(&["GNOME"], path_env));
    assert!(parsed_dbus_only.is_enabled_for_session(&["GNOME"], path_env, false));
    assert!(!parsed_dbus_only.is_enabled_for_session(&["GNOME"], path_env, true));

    let dbus_exec_path = store.entry_path("dev.nsh.dbus-exec").expect("path");
    atomic_write(&dbus_exec_path, dbus_with_exec.as_bytes()).expect("write dbus exec");
    let (_, parsed_dbus_exec) = store
        .read_entry("dev.nsh.dbus-exec")
        .expect("read")
        .expect("present");
    assert!(parsed_dbus_exec.is_enabled_for_session(&["GNOME"], path_env, false));
    assert!(parsed_dbus_exec.is_enabled_for_session(&["GNOME"], path_env, true));

    // Invalid X-systemd-skip still fails with EINVAL, and non-systemd keys still reject `yes`.
    let skip_invalid =
        "[Desktop Entry]\nType=Application\nName=Skip Bad\nExec=real-helper\nX-systemd-skip=maybe\n";
    let bad_path = store.entry_path("dev.nsh.skip-invalid").expect("path");
    atomic_write(&bad_path, skip_invalid.as_bytes()).expect("write invalid");
    assert_eq!(
        store
            .read_entry("dev.nsh.skip-invalid")
            .expect_err("invalid X-systemd-skip must fail")
            .code(),
        "EINVAL"
    );
    let gnome_yes_invalid = "[Desktop Entry]\nType=Application\nName=BadGnomeBool\nExec=real-helper\nX-GNOME-Autostart-enabled=yes\n";
    assert_eq!(
        parse_desktop_entry(gnome_yes_invalid)
            .expect_err("X-GNOME-Autostart-enabled must keep strict desktop bool rules")
            .code(),
        "EINVAL"
    );

    assert!(parse_systemd_autostart_target_state("active\n"));
    assert!(parse_systemd_autostart_target_state("activating"));
    assert!(parse_systemd_autostart_target_state("reloading"));
    assert!(!parse_systemd_autostart_target_state("inactive"));
    assert!(!parse_systemd_autostart_target_state("failed"));
    assert!(!parse_systemd_autostart_target_state(""));

    // Real filesystem checks for systemd target activation detection.
    let fake_booted = dir.path().join("systemd-booted");
    let fake_runtime_active = dir.path().join("runtime-active");
    let fake_runtime_gen_only = dir.path().join("runtime-gen-only");
    let fake_runtime_plain = dir.path().join("runtime-plain");
    std::fs::create_dir_all(&fake_booted).expect("create booted dir");
    std::fs::create_dir_all(fake_runtime_active.join("systemd")).expect("create systemd dir");
    std::fs::write(fake_runtime_active.join("systemd/private"), b"").expect("create private marker");
    std::fs::create_dir_all(fake_runtime_gen_only.join("systemd/generator.late"))
        .expect("create generator.late only");
    std::fs::create_dir_all(&fake_runtime_plain).expect("create plain runtime");

    assert!(is_systemd_xdg_autostart_active_for(
        &fake_booted,
        Some(&fake_runtime_active),
        true,
        Some("active"),
    ));
    assert!(is_systemd_xdg_autostart_active_for(
        &fake_booted,
        Some(&fake_runtime_active),
        true,
        Some("activating"),
    ));
    // Even with systemd user manager + generator, inactive target (e.g. Xfce native autostart) -> false!
    assert!(!is_systemd_xdg_autostart_active_for(
        &fake_booted,
        Some(&fake_runtime_active),
        true,
        Some("inactive"),
    ));
    assert!(!is_systemd_xdg_autostart_active_for(
        &fake_booted,
        Some(&fake_runtime_active),
        true,
        None,
    ));
    // generator.late directory alone without user manager/target -> false!
    assert!(!is_systemd_xdg_autostart_active_for(
        &fake_booted,
        Some(&fake_runtime_gen_only),
        true,
        Some("active"),
    ));
    assert!(!is_systemd_xdg_autostart_active_for(
        &fake_booted,
        Some(&fake_runtime_active),
        false,
        Some("active"),
    ));
    assert!(!is_systemd_xdg_autostart_active_for(
        &fake_booted,
        Some(&fake_runtime_plain),
        true,
        Some("active"),
    ));
    assert!(!is_systemd_xdg_autostart_active_for(
        &dir.path().join("missing-booted"),
        Some(&fake_runtime_active),
        true,
        Some("active"),
    ));
}

#[test]
fn entry_file_size_limit_rejects_sparse_oversized_and_allows_exact_limit() {
    use std::fs::File;

    use libautostart::MAX_ENTRY_FILE_BYTES;

    let dir = tempfile::tempdir().expect("tempdir");
    let xdg_store = AutostartStore::with_xdg_config_home(dir.path().join("xdg"));
    let mac_store = LaunchAgentStore::with_dir(dir.path().join("mac"));

    // 1. Huge sparse `.desktop` and `.plist` files (10 GiB logical size, zero disk blocks) must fail
    // immediately with EFBIG without exhausting memory, while sibling valid entries still read cleanly.
    let sparse_len = 10u64 * 1024 * 1024 * 1024;
    let sparse_desktop = xdg_store.entry_path("dev.nsh.sparse-huge").expect("path");
    std::fs::create_dir_all(sparse_desktop.parent().expect("parent")).expect("mkdir");
    let f = File::create(&sparse_desktop).expect("create sparse desktop");
    f.set_len(sparse_len).expect("set_len sparse desktop");
    drop(f);
    assert_eq!(
        xdg_store
            .read_entry("dev.nsh.sparse-huge")
            .expect_err("sparse oversized desktop must return EFBIG")
            .code(),
        "EFBIG"
    );

    let sparse_plist = mac_store.entry_path("dev.nsh.sparse-huge").expect("path");
    std::fs::create_dir_all(sparse_plist.parent().expect("parent")).expect("mkdir");
    let f = File::create(&sparse_plist).expect("create sparse plist");
    f.set_len(sparse_len).expect("set_len sparse plist");
    drop(f);
    assert_eq!(
        mac_store
            .read_entry("dev.nsh.sparse-huge")
            .expect_err("sparse oversized plist must return EFBIG")
            .code(),
        "EFBIG"
    );

    // Sibling valid entries in the same directories continue to work cleanly.
    xdg_store
        .enable("dev.nsh.sibling-ok", "Sibling", "/bin/sh", &[], false, None)
        .expect("enable sibling desktop");
    assert!(
        xdg_store
            .read_entry("dev.nsh.sibling-ok")
            .expect("read sibling desktop")
            .is_some()
    );
    mac_store
        .enable("dev.nsh.sibling-ok", "/bin/sh", &[], false)
        .expect("enable sibling plist");
    assert!(
        mac_store
            .read_entry("dev.nsh.sibling-ok")
            .expect("read sibling plist")
            .is_some()
    );

    // 2. Exact MAX_ENTRY_FILE_BYTES valid desktop & plist succeed; MAX_ENTRY_FILE_BYTES + 1 fails with EFBIG.
    let base_desktop = "[Desktop Entry]\nType=Application\nName=Exact\nExec=/usr/bin/true\n#";
    let pad_len = MAX_ENTRY_FILE_BYTES - base_desktop.len() - 1;
    let exact_desktop = format!("{base_desktop}{}\n", "a".repeat(pad_len));
    assert_eq!(exact_desktop.len(), MAX_ENTRY_FILE_BYTES);
    let exact_desktop_path = xdg_store.entry_path("dev.nsh.exact-limit").expect("path");
    atomic_write(&exact_desktop_path, exact_desktop.as_bytes()).expect("write exact desktop");
    let (_, parsed_desktop) = xdg_store
        .read_entry("dev.nsh.exact-limit")
        .expect("read exact desktop")
        .expect("present");
    assert_eq!(parsed_desktop.name, "Exact");

    let over_desktop_path = xdg_store.entry_path("dev.nsh.over-by-one").expect("path");
    let over_desktop = format!("{exact_desktop}x");
    assert_eq!(over_desktop.len(), MAX_ENTRY_FILE_BYTES + 1);
    assert_eq!(
        atomic_write(&over_desktop_path, over_desktop.as_bytes())
            .expect_err("atomic_write over limit must return EFBIG")
            .code(),
        "EFBIG"
    );
    assert!(!over_desktop_path.exists());
    std::fs::write(&over_desktop_path, over_desktop.as_bytes()).expect("write raw over desktop");
    assert_eq!(
        xdg_store
            .read_entry("dev.nsh.over-by-one")
            .expect_err("over-by-one desktop must return EFBIG")
            .code(),
        "EFBIG"
    );

    let plist_prefix = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Label</key><string>dev.nsh.exact-plist</string><key>Program</key><string>/usr/bin/true</string><key>RunAtLoad</key><true/><!--"#;
    let plist_suffix = "--></dict></plist>";
    let plist_pad = MAX_ENTRY_FILE_BYTES - plist_prefix.len() - plist_suffix.len();
    let exact_plist = format!("{plist_prefix}{}{plist_suffix}", "b".repeat(plist_pad));
    assert_eq!(exact_plist.len(), MAX_ENTRY_FILE_BYTES);
    let exact_plist_path = mac_store.entry_path("dev.nsh.exact-plist").expect("path");
    atomic_write(&exact_plist_path, exact_plist.as_bytes()).expect("write exact plist");
    let (_, parsed_plist) = mac_store
        .read_entry("dev.nsh.exact-plist")
        .expect("read exact plist")
        .expect("present");
    assert_eq!(parsed_plist.label, "dev.nsh.exact-plist");

    let over_plist_path = mac_store.entry_path("dev.nsh.over-plist").expect("path");
    let over_plist = format!("{exact_plist} ");
    std::fs::write(&over_plist_path, over_plist.as_bytes()).expect("write raw over plist");
    assert_eq!(
        mac_store
            .read_entry("dev.nsh.over-plist")
            .expect_err("over-by-one plist must return EFBIG")
            .code(),
        "EFBIG"
    );
}

#[test]
fn classic_snap_confinement_allows_autostart_while_strict_and_devmode_reject() {
    use std::fs::File;

    use libautostart::{MAX_ENTRY_FILE_BYTES, is_snap_sandbox_for};

    let dir = tempfile::tempdir().expect("tempdir");

    let make_snap = |name: &str, yaml: Option<&str>| {
        let root = dir.path().join(name);
        let exe = root.join("bin/app");
        std::fs::create_dir_all(exe.parent().expect("parent")).expect("mkdir bin");
        if let Some(content) = yaml {
            let meta_dir = root.join("meta");
            std::fs::create_dir_all(&meta_dir).expect("mkdir meta");
            std::fs::write(meta_dir.join("snap.yaml"), content).expect("write snap.yaml");
        }
        (root, exe)
    };

    // Classic snaps (plain, quoted value, quoted key, spaces around colon, comments) -> NOT sandboxed.
    for (name, yaml) in [
        ("classic-plain", "name: demo\nversion: '1.0'\nconfinement: classic\n"),
        ("classic-single-quote", "name: demo\nconfinement: 'classic'\n"),
        ("classic-double-quote", "name: demo\nconfinement: \"classic\"\n"),
        ("classic-comment", "name: demo\nconfinement: classic # unconfined\n"),
        ("classic-dquote-key", "name: demo\n\"confinement\": classic\n"),
        ("classic-squote-key", "name: demo\n'confinement' : \"classic\" # ok\n"),
        ("classic-space-colon", "name: demo\nconfinement : 'classic'\n"),
        ("classic-dquote-nospace", "name: demo\n\"confinement\":classic\n"),
        ("classic-indented-top", "  name: demo\n  confinement: classic\n"),
        (
            "classic-indented-directive",
            "%YAML 1.2\n---\n  # indented top-level mapping\n  name: demo\n  \"confinement\": classic\n",
        ),
    ] {
        let (root, exe) = make_snap(name, Some(yaml));
        assert!(
            !is_snap_sandbox_for(Some(root.as_os_str()), &exe),
            "{name} must not be rejected as sandboxed"
        );
    }

    // Strict, devmode, nested-only key, malformed quotes, duplicates, missing snap.yaml -> sandboxed.
    for (name, yaml) in [
        ("strict-snap", Some("name: demo\nconfinement: strict\n")),
        ("strict-dquote-key", Some("name: demo\n\"confinement\": strict\n")),
        ("devmode-snap", Some("name: demo\nconfinement: devmode\n")),
        ("nested-only", Some("name: demo\napps:\n  confinement: classic\n")),
        ("nested-quoted-only", Some("name: demo\napps:\n  \"confinement\": classic\n")),
        (
            "indented-nested-only",
            Some("  name: demo\n  apps:\n    confinement: classic\n"),
        ),
        ("dedented-malformed", Some("  name: demo\nconfinement: classic\n")),
        ("malformed-trailing", Some("name: demo\n\"confinement\": \"classic\" extra\n")),
        ("malformed-unclosed", Some("name: demo\n\"confinement\": \"classic\n")),
        (
            "duplicate-confinement",
            Some("name: demo\nconfinement: classic\nconfinement: strict\n"),
        ),
        ("missing-yaml", None),
    ] {
        let (root, exe) = make_snap(name, yaml);
        assert!(
            is_snap_sandbox_for(Some(root.as_os_str()), &exe),
            "{name} must be rejected as sandboxed"
        );
    }

    // Oversized snap.yaml fails closed as sandboxed without reading huge file.
    let (huge_root, huge_exe) = make_snap("huge-yaml", None);
    std::fs::create_dir_all(huge_root.join("meta")).expect("mkdir meta");
    let f = File::create(huge_root.join("meta/snap.yaml")).expect("create huge snap.yaml");
    f.set_len((MAX_ENTRY_FILE_BYTES as u64) + 4096).expect("set_len");
    drop(f);
    assert!(is_snap_sandbox_for(Some(huge_root.as_os_str()), &huge_exe));
}

#[test]
fn macos_bplist00_launch_agent_parsing_and_malformed_rejection() {
    use libautostart::parse_launch_agent_plist_bytes;

    // Minimal real Apple bplist00 encoder for generating authentic binary plist files in tests.
    enum TestPlist {
        Bool(bool),
        Int(u64),
        Ascii(String),
        Utf16(String),
        Array(Vec<TestPlist>),
        Dict(Vec<(String, TestPlist)>),
    }

    fn write_len(buf: &mut Vec<u8>, kind: u8, len: usize) {
        if len < 0x0F {
            buf.push((kind << 4) | (len as u8));
        } else if len <= u8::MAX as usize {
            buf.push((kind << 4) | 0x0F);
            buf.push(0x10);
            buf.push(len as u8);
        } else {
            buf.push((kind << 4) | 0x0F);
            buf.push(0x11);
            buf.extend_from_slice(&(len as u16).to_be_bytes());
        }
    }

    fn flatten<'a>(node: &'a TestPlist, out: &mut Vec<RawObj<'a>>) -> usize {
        let idx = out.len();
        out.push(RawObj::Placeholder);
        let obj = match node {
            TestPlist::Bool(b) => RawObj::Bool(*b),
            TestPlist::Int(n) => RawObj::Int(*n),
            TestPlist::Ascii(s) => RawObj::Ascii(s.as_str()),
            TestPlist::Utf16(s) => RawObj::Utf16(s.as_str()),
            TestPlist::Array(items) => {
                let refs = items.iter().map(|it| flatten(it, out)).collect();
                RawObj::Array(refs)
            },
            TestPlist::Dict(entries) => {
                let mut key_refs = Vec::with_capacity(entries.len());
                let mut val_refs = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    let k_idx = out.len();
                    out.push(RawObj::Ascii(k.as_str()));
                    key_refs.push(k_idx);
                    val_refs.push(flatten(v, out));
                }
                RawObj::Dict(key_refs, val_refs)
            },
        };
        out[idx] = obj;
        idx
    }

    enum RawObj<'a> {
        Placeholder,
        Bool(bool),
        Int(u64),
        Ascii(&'a str),
        Utf16(&'a str),
        Array(Vec<usize>),
        Dict(Vec<usize>, Vec<usize>),
    }

    fn encode_bplist00(root: &TestPlist) -> Vec<u8> {
        let mut objs = Vec::new();
        let top = flatten(root, &mut objs);
        let ref_size: u8 = if objs.len() <= u8::MAX as usize { 1 } else { 2 };

        let mut buf = Vec::from(*b"bplist00");
        let mut offsets = Vec::with_capacity(objs.len());
        for obj in &objs {
            offsets.push(buf.len());
            match obj {
                RawObj::Bool(false) => buf.push(0x08),
                RawObj::Bool(true) => buf.push(0x09),
                RawObj::Int(v) => {
                    buf.push(0x13);
                    buf.extend_from_slice(&v.to_be_bytes());
                },
                RawObj::Ascii(s) => {
                    write_len(&mut buf, 0x5, s.len());
                    buf.extend_from_slice(s.as_bytes());
                },
                RawObj::Utf16(s) => {
                    let units: Vec<u16> = s.encode_utf16().collect();
                    write_len(&mut buf, 0x6, units.len());
                    for u in units {
                        buf.extend_from_slice(&u.to_be_bytes());
                    }
                },
                RawObj::Array(refs) => {
                    write_len(&mut buf, 0xA, refs.len());
                    for &r in refs {
                        if ref_size == 1 {
                            buf.push(r as u8);
                        } else {
                            buf.extend_from_slice(&(r as u16).to_be_bytes());
                        }
                    }
                },
                RawObj::Dict(keys, vals) => {
                    write_len(&mut buf, 0xD, keys.len());
                    for &r in keys.iter().chain(vals.iter()) {
                        if ref_size == 1 {
                            buf.push(r as u8);
                        } else {
                            buf.extend_from_slice(&(r as u16).to_be_bytes());
                        }
                    }
                },
                RawObj::Placeholder => unreachable!(),
            }
        }
        let offset_table_offset = buf.len() as u64;
        let offset_size: u8 = if offset_table_offset <= u8::MAX as u64 {
            1
        } else {
            2
        };
        for off in offsets {
            if offset_size == 1 {
                buf.push(off as u8);
            } else {
                buf.extend_from_slice(&(off as u16).to_be_bytes());
            }
        }
        // 32-byte trailer
        buf.extend_from_slice(&[0u8; 6]);
        buf.push(offset_size);
        buf.push(ref_size);
        buf.extend_from_slice(&(objs.len() as u64).to_be_bytes());
        buf.extend_from_slice(&(top as u64).to_be_bytes());
        buf.extend_from_slice(&offset_table_offset.to_be_bytes());
        buf
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());
    let sentinel = dir.path().join("sentinel.flag");
    std::fs::write(&sentinel, b"ok").expect("write sentinel");

    // 1. Valid bplist00 with RunAtLoad=true, ProgramArguments (ASCII + UTF-16BE Unicode, >15 byte extended length).
    let bin_basic = encode_bplist00(&TestPlist::Dict(vec![
        ("Label".to_owned(), TestPlist::Ascii("dev.nsh.bplist-basic".to_owned())),
        (
            "ProgramArguments".to_owned(),
            TestPlist::Array(vec![
                TestPlist::Ascii("/Applications/My App.app/Contents/MacOS/my-app".to_owned()),
                TestPlist::Utf16("--greeting=你好🚀".to_owned()),
            ]),
        ),
        ("RunAtLoad".to_owned(), TestPlist::Bool(true)),
        ("ThrottleInterval".to_owned(), TestPlist::Int(10)),
    ]));
    let basic_path = store.entry_path("dev.nsh.bplist-basic").expect("path");
    atomic_write(&basic_path, &bin_basic).expect("write bplist");
    let (_, parsed) = store
        .read_entry("dev.nsh.bplist-basic")
        .expect("bplist must parse")
        .expect("present");
    assert_eq!(parsed.label, "dev.nsh.bplist-basic");
    assert_eq!(
        parsed.program_arguments,
        vec![
            "/Applications/My App.app/Contents/MacOS/my-app".to_owned(),
            "--greeting=你好🚀".to_owned()
        ]
    );
    assert!(parsed.run_at_load);
    assert!(parsed.is_enabled());

    // 2. Valid bplist00 with Program, KeepAlive.PathState, Disabled=true, and launchd override.
    let bin_ka = encode_bplist00(&TestPlist::Dict(vec![
        ("Label".to_owned(), TestPlist::Ascii("dev.nsh.bplist-ka".to_owned())),
        ("Program".to_owned(), TestPlist::Ascii("/usr/bin/true".to_owned())),
        ("Disabled".to_owned(), TestPlist::Bool(true)),
        (
            "KeepAlive".to_owned(),
            TestPlist::Dict(vec![(
                "PathState".to_owned(),
                TestPlist::Dict(vec![(sentinel.to_string_lossy().into_owned(), TestPlist::Bool(true))]),
            )]),
        ),
    ]));
    let ka_path = store.entry_path("dev.nsh.bplist-ka").expect("path");
    atomic_write(&ka_path, &bin_ka).expect("write ka bplist");
    let (_, parsed_ka) = store
        .read_entry("dev.nsh.bplist-ka")
        .expect("ka bplist must parse")
        .expect("present");
    assert!(parsed_ka.disabled);
    assert!(!parsed_ka.is_enabled());
    assert!(parsed_ka.is_enabled_with_override(Some(false)));

    // 3. Malformed bplist00 cases must all return EINVAL cleanly.
    // 3a. Truncated bplist00.
    assert_eq!(
        parse_launch_agent_plist_bytes(b"bplist00short")
            .expect_err("truncated bplist must fail")
            .code(),
        "EINVAL"
    );
    // 3b. Non-dict root.
    let non_dict = encode_bplist00(&TestPlist::Array(vec![TestPlist::Ascii("x".to_owned())]));
    assert_eq!(
        parse_launch_agent_plist_bytes(&non_dict)
            .expect_err("non-dict root must fail")
            .code(),
        "EINVAL"
    );
    // 3c. Non-string Label.
    let bad_label = encode_bplist00(&TestPlist::Dict(vec![
        ("Label".to_owned(), TestPlist::Bool(false)),
        ("Program".to_owned(), TestPlist::Ascii("/usr/bin/true".to_owned())),
    ]));
    assert_eq!(
        parse_launch_agent_plist_bytes(&bad_label)
            .expect_err("non-string label must fail")
            .code(),
        "EINVAL"
    );
    // 3d. Duplicate ProgramArguments.
    let dup_pa = encode_bplist00(&TestPlist::Dict(vec![
        ("Label".to_owned(), TestPlist::Ascii("dev.nsh.dup".to_owned())),
        (
            "ProgramArguments".to_owned(),
            TestPlist::Array(vec![TestPlist::Ascii("/usr/bin/true".to_owned())]),
        ),
        (
            "ProgramArguments".to_owned(),
            TestPlist::Array(vec![TestPlist::Ascii("/usr/bin/false".to_owned())]),
        ),
    ]));
    assert_eq!(
        parse_launch_agent_plist_bytes(&dup_pa)
            .expect_err("duplicate ProgramArguments must fail")
            .code(),
        "EINVAL"
    );
    // 3e. Cyclic object graph (root dict points to itself as value).
    let mut cyclic = Vec::from(*b"bplist00");
    // obj 0 at offset 8: Dict(1): key=1, val=0 (cycle!)
    cyclic.extend_from_slice(&[0xD1, 1, 0]);
    // obj 1 at offset 11: Ascii("a")
    cyclic.extend_from_slice(&[0x51, b'a']);
    // offset table at offset 13: [8, 11]
    let off_table = cyclic.len() as u64;
    cyclic.extend_from_slice(&[8, 11]);
    // 32-byte trailer
    cyclic.extend_from_slice(&[0u8; 6]);
    cyclic.push(1); // offset_int_size
    cyclic.push(1); // object_ref_size
    cyclic.extend_from_slice(&2u64.to_be_bytes()); // num_objects
    cyclic.extend_from_slice(&0u64.to_be_bytes()); // top_object
    cyclic.extend_from_slice(&off_table.to_be_bytes());
    assert_eq!(
        parse_launch_agent_plist_bytes(&cyclic)
            .expect_err("cyclic bplist must fail")
            .code(),
        "EINVAL"
    );

    // 3f. Exponential DAG-bomb bplist (object i is Array([i+1, i+1]) for 24 levels -> 2^24 visits)
    // must be rejected cleanly by the visit budget without blowing memory or CPU.
    let mut dag = Vec::from(*b"bplist00");
    let levels: usize = 24;
    let mut dag_offsets = Vec::with_capacity(levels + 3);
    // obj 0: root dict { "Label": "x", "Bomb": obj 3 }
    dag_offsets.push(dag.len() as u16);
    dag.extend_from_slice(&[0xD2, 1, 2, 1, 3]);
    // obj 1: "Label"
    dag_offsets.push(dag.len() as u16);
    dag.extend_from_slice(b"\x55Label");
    // obj 2: "Bomb"
    dag_offsets.push(dag.len() as u16);
    dag.extend_from_slice(b"\x54Bomb");
    for lvl in 0..levels {
        let next = (3 + lvl + 1) as u8;
        dag_offsets.push(dag.len() as u16);
        dag.extend_from_slice(&[0xA2, next, next]);
    }
    // leaf obj (3 + levels): true
    dag_offsets.push(dag.len() as u16);
    dag.push(0x09);
    let dag_off_table = dag.len() as u64;
    for off in &dag_offsets {
        dag.extend_from_slice(&off.to_be_bytes());
    }
    dag.extend_from_slice(&[0u8; 6]);
    dag.push(2); // offset_int_size
    dag.push(1); // object_ref_size
    dag.extend_from_slice(&(dag_offsets.len() as u64).to_be_bytes());
    dag.extend_from_slice(&0u64.to_be_bytes());
    dag.extend_from_slice(&dag_off_table.to_be_bytes());
    assert_eq!(
        parse_launch_agent_plist_bytes(&dag)
            .expect_err("exponential DAG bplist must fail")
            .code(),
        "EINVAL"
    );

    // 3g. Cross-check with real external plistlib binary1 output when python3 is present on the host.
    if let Ok(output) = std::process::Command::new("python3")
        .args([
            "-c",
            "import plistlib, sys; sys.stdout.buffer.write(plistlib.dumps({'Label': 'dev.nsh.py-bplist', 'ProgramArguments': ['/usr/bin/true', '--mode=αβγ'], 'RunAtLoad': True, 'ThrottleInterval': 30, 'KeepAlive': {'SuccessfulExit': False}}, fmt=plistlib.FMT_BINARY))",
        ])
        .output()
        && output.status.success()
        && output.stdout.starts_with(b"bplist00")
    {
        let py_path = store.entry_path("dev.nsh.py-bplist").expect("path");
        atomic_write(&py_path, &output.stdout).expect("write python bplist");
        let (_, parsed_py) = store
            .read_entry("dev.nsh.py-bplist")
            .expect("python plistlib bplist00 must parse")
            .expect("present");
        assert_eq!(parsed_py.label, "dev.nsh.py-bplist");
        assert_eq!(
            parsed_py.program_arguments,
            vec!["/usr/bin/true".to_owned(), "--mode=αβγ".to_owned()]
        );
        assert!(parsed_py.run_at_load);
        assert_eq!(parsed_py.keep_alive_successful_exit, Some(false));
        assert!(parsed_py.is_enabled());
    }
}

#[test]
fn macos_plist_path_state_short_circuits_when_disabled_or_run_at_load() {
    use libautostart::ParsedPlistEntry;

    let dir = tempfile::tempdir().expect("tempdir");
    let flag_path = dir.path().join("trigger.flag");
    std::fs::write(&flag_path, b"present").expect("write flag");
    let flag_str = flag_path.to_string_lossy().into_owned();

    // Disabled=true short-circuits to false even when PathState matches an existing file.
    let disabled_entry = ParsedPlistEntry {
        label: "dev.nsh.disabled-ps".to_owned(),
        program_arguments: vec!["/usr/bin/true".to_owned()],
        run_at_load: false,
        keep_alive: false,
        keep_alive_successful_exit: None,
        disabled: true,
        keep_alive_path_state: vec![(flag_str.clone(), true)],
    };
    assert!(!disabled_entry.is_enabled());
    assert!(!disabled_entry.is_enabled_with_override(Some(true)));

    // RunAtLoad=true short-circuits to true regardless of PathState.
    let run_at_load_entry = ParsedPlistEntry {
        label: "dev.nsh.ral-ps".to_owned(),
        program_arguments: vec!["/usr/bin/true".to_owned()],
        run_at_load: true,
        keep_alive: false,
        keep_alive_successful_exit: None,
        disabled: false,
        keep_alive_path_state: vec![(flag_str.clone(), false)],
    };
    assert!(run_at_load_entry.is_enabled());

    // PathState-only entry evaluates filesystem existence dynamically.
    let path_state_only = ParsedPlistEntry {
        label: "dev.nsh.ps-only".to_owned(),
        program_arguments: vec!["/usr/bin/true".to_owned()],
        run_at_load: false,
        keep_alive: false,
        keep_alive_successful_exit: None,
        disabled: false,
        keep_alive_path_state: vec![(flag_str, true)],
    };
    assert!(path_state_only.is_enabled());
    std::fs::remove_file(&flag_path).expect("remove flag");
    assert!(!path_state_only.is_enabled());
}

#[test]
fn macos_bplist00_shared_string_budget_rejects_amplification_and_allows_single_ref() {
    use libautostart::MAX_ENTRY_FILE_BYTES;

    // Build a real bplist00 where a 512 KiB ASCII string is referenced `repeat_count` times
    // inside an array under a benign top-level key (`Extra`). Total file size stays well below 1 MiB.
    fn build_shared_string_bplist(payload_len: usize, repeat_count: usize, utf16: bool) -> Vec<u8> {
        let mut buf = Vec::from(*b"bplist00");
        let mut offsets: Vec<u32> = Vec::new();

        // obj 0: root dict { "Label": obj 2, "Program": obj 4, "RunAtLoad": obj 6, "Extra": obj 8 }
        offsets.push(buf.len() as u32);
        buf.extend_from_slice(&[0xD4, 1, 3, 5, 7, 2, 4, 6, 8]);

        let push_ascii = |buf: &mut Vec<u8>, offsets: &mut Vec<u32>, s: &str| {
            offsets.push(buf.len() as u32);
            if s.len() < 0x0F {
                buf.push(0x50 | (s.len() as u8));
            } else {
                buf.push(0x5F);
                buf.push(0x10);
                buf.push(s.len() as u8);
            }
            buf.extend_from_slice(s.as_bytes());
        };

        // obj 1..=6
        push_ascii(&mut buf, &mut offsets, "Label");
        push_ascii(&mut buf, &mut offsets, "dev.nsh.shared-str");
        push_ascii(&mut buf, &mut offsets, "Program");
        push_ascii(&mut buf, &mut offsets, "/usr/bin/true");
        push_ascii(&mut buf, &mut offsets, "RunAtLoad");
        offsets.push(buf.len() as u32);
        buf.push(0x09); // true
        // obj 7: "Extra"
        push_ascii(&mut buf, &mut offsets, "Extra");
        // obj 8: Array of `repeat_count` references to obj 9
        offsets.push(buf.len() as u32);
        if repeat_count < 0x0F {
            buf.push(0xA0 | (repeat_count as u8));
        } else if repeat_count <= u8::MAX as usize {
            buf.push(0xAF);
            buf.push(0x10);
            buf.push(repeat_count as u8);
        } else {
            buf.push(0xAF);
            buf.push(0x11);
            buf.extend_from_slice(&(repeat_count as u16).to_be_bytes());
        }
        buf.extend(std::iter::repeat_n(9u8, repeat_count));
        // obj 9: big shared string
        offsets.push(buf.len() as u32);
        if utf16 {
            buf.push(0x6F);
            buf.push(0x12);
            buf.extend_from_slice(&(payload_len as u32).to_be_bytes());
            for _ in 0..payload_len {
                buf.extend_from_slice(&0x4E2Du16.to_be_bytes()); // '中' (3 bytes in UTF-8)
            }
        } else {
            buf.push(0x5F);
            buf.push(0x12);
            buf.extend_from_slice(&(payload_len as u32).to_be_bytes());
            buf.extend(std::iter::repeat_n(b'A', payload_len));
        }

        let offset_table_offset = buf.len() as u64;
        for off in &offsets {
            buf.extend_from_slice(&off.to_be_bytes());
        }
        // 32-byte trailer
        buf.extend_from_slice(&[0u8; 6]);
        buf.push(4); // offset_int_size = 4
        buf.push(1); // object_ref_size = 1
        buf.extend_from_slice(&(offsets.len() as u64).to_be_bytes());
        buf.extend_from_slice(&0u64.to_be_bytes());
        buf.extend_from_slice(&offset_table_offset.to_be_bytes());
        buf
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    // 1. 512 KiB ASCII string referenced once -> parses cleanly.
    let single_ascii = build_shared_string_bplist(512 * 1024, 1, false);
    assert!(single_ascii.len() < MAX_ENTRY_FILE_BYTES);
    let single_path = store.entry_path("dev.nsh.shared-single").expect("path");
    atomic_write(&single_path, &single_ascii).expect("write single ascii");
    let (_, parsed) = store
        .read_entry("dev.nsh.shared-single")
        .expect("single 512 KiB string must parse")
        .expect("present");
    assert_eq!(parsed.label, "dev.nsh.shared-str");
    assert!(parsed.is_enabled());

    // 2. Same 512 KiB ASCII string referenced 8,192 times (~520 KiB on disk, 4 GiB expanded) -> EINVAL.
    let bomb_ascii = build_shared_string_bplist(512 * 1024, 8192, false);
    assert!(bomb_ascii.len() < MAX_ENTRY_FILE_BYTES);
    let bomb_path = store.entry_path("dev.nsh.shared-bomb-ascii").expect("path");
    atomic_write(&bomb_path, &bomb_ascii).expect("write ascii bomb");
    assert_eq!(
        store
            .read_entry("dev.nsh.shared-bomb-ascii")
            .expect_err("shared ASCII string bomb must fail with EINVAL")
            .code(),
        "EINVAL"
    );

    // 3. 128K UTF-16 code units (256 KiB raw, 384 KiB worst-case UTF-8) referenced once vs 16 times.
    let single_utf16 = build_shared_string_bplist(128 * 1024, 1, true);
    assert!(single_utf16.len() < MAX_ENTRY_FILE_BYTES);
    let single_u16_path = store.entry_path("dev.nsh.shared-u16-single").expect("path");
    atomic_write(&single_u16_path, &single_utf16).expect("write single utf16");
    assert!(
        store
            .read_entry("dev.nsh.shared-u16-single")
            .expect("single utf16 must parse")
            .is_some()
    );

    let bomb_utf16 = build_shared_string_bplist(128 * 1024, 16, true);
    assert!(bomb_utf16.len() < MAX_ENTRY_FILE_BYTES);
    let bomb_u16_path = store.entry_path("dev.nsh.shared-u16-bomb").expect("path");
    atomic_write(&bomb_u16_path, &bomb_utf16).expect("write utf16 bomb");
    assert_eq!(
        store
            .read_entry("dev.nsh.shared-u16-bomb")
            .expect_err("shared UTF-16 string bomb must fail with EINVAL")
            .code(),
        "EINVAL"
    );

    // 4. Cross-check with real Python plistlib binary1 deduplicated shared strings when python3 exists.
    if let Ok(out) = std::process::Command::new("python3")
        .args([
            "-c",
            "import plistlib, sys; s = 'X' * (512 * 1024); sys.stdout.buffer.write(plistlib.dumps({'Label': 'dev.nsh.py-bomb', 'Program': '/usr/bin/true', 'RunAtLoad': True, 'Junk': [s] * 32}, fmt=plistlib.FMT_BINARY))",
        ])
        .output()
        && out.status.success()
        && out.stdout.starts_with(b"bplist00")
    {
        assert!(out.stdout.len() < MAX_ENTRY_FILE_BYTES);
        let py_bomb_path = store.entry_path("dev.nsh.py-shared-bomb").expect("path");
        atomic_write(&py_bomb_path, &out.stdout).expect("write python bomb");
        assert_eq!(
            store
                .read_entry("dev.nsh.py-shared-bomb")
                .expect_err("python plistlib shared-string bomb must return EINVAL")
                .code(),
            "EINVAL"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_systemctl_wrapper_holding_stdout_returns_before_background_exit() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    use libautostart::{parse_systemd_autostart_target_state, query_systemd_target_state_via};

    let dir = tempfile::tempdir().expect("tempdir");

    // 1. Wrapper emits `active\n` and spawns a 5-second background sleeper inheriting stdout fd.
    let active_wrapper = dir.path().join("systemctl-active-bg");
    std::fs::write(&active_wrapper, "#!/bin/sh\nsleep 5 &\nprintf 'active\\n'\nexit 0\n")
        .expect("write active wrapper");
    std::fs::set_permissions(&active_wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod active wrapper");

    let start = Instant::now();
    let state = query_systemd_target_state_via(active_wrapper.as_os_str(), Duration::from_millis(500));
    let elapsed = start.elapsed();
    assert_eq!(state.as_deref(), Some("active"));
    assert!(parse_systemd_autostart_target_state(state.as_deref().unwrap_or("")));
    assert!(
        elapsed < Duration::from_secs(2),
        "query must return promptly before 5s background sleeper exits; elapsed={elapsed:?}"
    );

    // 2. Wrapper exits 0 with no output while background sleeper holds stdout open -> bounded by timeout.
    let silent_wrapper = dir.path().join("systemctl-silent-bg");
    std::fs::write(&silent_wrapper, "#!/bin/sh\nsleep 5 &\nexit 0\n").expect("write silent wrapper");
    std::fs::set_permissions(&silent_wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod silent wrapper");

    let start = Instant::now();
    let state = query_systemd_target_state_via(silent_wrapper.as_os_str(), Duration::from_millis(150));
    let elapsed = start.elapsed();
    assert!(!state.as_deref().is_some_and(parse_systemd_autostart_target_state));
    assert!(
        elapsed < Duration::from_secs(2),
        "silent wrapper holding stdout must return at timeout, not wait 5s; elapsed={elapsed:?}"
    );

    // 3. Duration::MAX must not panic on Instant::now() + timeout.
    let ok_wrapper = dir.path().join("systemctl-ok");
    std::fs::write(&ok_wrapper, "#!/bin/sh\nprintf 'inactive\\n'\nexit 0\n").expect("write ok wrapper");
    std::fs::set_permissions(&ok_wrapper, std::fs::Permissions::from_mode(0o755)).expect("chmod ok wrapper");
    let max_res = query_systemd_target_state_via(ok_wrapper.as_os_str(), Duration::MAX);
    assert_eq!(max_res.as_deref(), Some("inactive"));

    // 4. Long-running child under short timeout is killed and reaped.
    let pid_file = dir.path().join("hung.pid");
    let hung_wrapper = dir.path().join("systemctl-hung");
    std::fs::write(
        &hung_wrapper,
        format!("#!/bin/sh\necho $$ > \"{}\"\nexec sleep 30\n", pid_file.display()),
    )
    .expect("write hung wrapper");
    std::fs::set_permissions(&hung_wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod hung wrapper");
    let start = Instant::now();
    let hung_res = query_systemd_target_state_via(hung_wrapper.as_os_str(), Duration::from_millis(80));
    assert!(hung_res.is_none());
    assert!(start.elapsed() < Duration::from_secs(2));
    if let Ok(pid_str) = std::fs::read_to_string(&pid_file)
        && let Ok(raw_pid) = pid_str.trim().parse::<i32>()
        && let Some(pid) = rustix::process::Pid::from_raw(raw_pid)
    {
        assert!(
            rustix::process::test_kill_process(pid).is_err(),
            "timed-out child pid {raw_pid} must be killed and reaped"
        );
    }
}

#[test]
fn windows_entry_status_preserves_run_path_when_startup_approved_disabled() {
    use libautostart::resolve_windows_entry_status;

    let disabled_mark = [0x03u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let enabled_mark = [0x02u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let expected_path = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\\dev.nsh.win-status";

    // Run value exists + disabled in StartupApproved -> enabled=false, entry_path preserved!
    assert_eq!(
        resolve_windows_entry_status("dev.nsh.win-status", true, Some(&disabled_mark)),
        (false, Some(expected_path.to_owned()))
    );
    // Run value exists + enabled or absent in StartupApproved -> enabled=true, entry_path present.
    assert_eq!(
        resolve_windows_entry_status("dev.nsh.win-status", true, Some(&enabled_mark)),
        (true, Some(expected_path.to_owned()))
    );
    assert_eq!(
        resolve_windows_entry_status("dev.nsh.win-status", true, None),
        (true, Some(expected_path.to_owned()))
    );
    // Run value deleted (even with stale StartupApproved record) -> enabled=false, entry_path=None.
    assert_eq!(
        resolve_windows_entry_status("dev.nsh.win-status", false, Some(&disabled_mark)),
        (false, None)
    );
    assert_eq!(resolve_windows_entry_status("dev.nsh.win-status", false, None), (false, None));
}

#[test]
fn macos_launchctl_target_and_windows_approved_enable_mark_helpers() {
    use libautostart::{
        WINDOWS_STARTUP_APPROVED_ENABLED_MARK, format_launchctl_service_target, is_windows_startup_approved,
        resolve_windows_entry_status,
    };

    assert_eq!(format_launchctl_service_target(501, "dev.nsh.app"), "gui/501/dev.nsh.app");
    assert_eq!(WINDOWS_STARTUP_APPROVED_ENABLED_MARK.len(), 12);
    assert!(is_windows_startup_approved(Some(&WINDOWS_STARTUP_APPROVED_ENABLED_MARK)));

    let disabled_mark = [0x03u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let expected_path = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\\dev.nsh.reenable";
    assert_eq!(
        resolve_windows_entry_status("dev.nsh.reenable", true, Some(&disabled_mark)),
        (false, Some(expected_path.to_owned()))
    );
    assert_eq!(
        resolve_windows_entry_status("dev.nsh.reenable", true, Some(&WINDOWS_STARTUP_APPROVED_ENABLED_MARK)),
        (true, Some(expected_path.to_owned()))
    );
}

#[test]
fn macos_bplist00_supports_24bit_3byte_offset_and_ref_tables() {
    // Build a valid ~70 KiB bplist00 using 3-byte offset table entries and 3-byte object references.
    let mut buf = Vec::from(*b"bplist00");
    let mut offsets: Vec<u32> = Vec::new();

    let push_be24 = |buf: &mut Vec<u8>, v: u32| {
        buf.push(((v >> 16) & 0xFF) as u8);
        buf.push(((v >> 8) & 0xFF) as u8);
        buf.push((v & 0xFF) as u8);
    };

    // obj 0: root dict with 4 keys (3-byte refs)
    offsets.push(buf.len() as u32);
    buf.push(0xD4);
    for k_ref in [1u32, 3, 5, 7] {
        push_be24(&mut buf, k_ref);
    }
    for v_ref in [2u32, 4, 6, 8] {
        push_be24(&mut buf, v_ref);
    }

    let push_ascii = |buf: &mut Vec<u8>, offsets: &mut Vec<u32>, s: &str| {
        offsets.push(buf.len() as u32);
        if s.len() < 0x0F {
            buf.push(0x50 | (s.len() as u8));
        } else {
            buf.push(0x5F);
            buf.push(0x10);
            buf.push(s.len() as u8);
        }
        buf.extend_from_slice(s.as_bytes());
    };

    // obj 1: "Padding"
    push_ascii(&mut buf, &mut offsets, "Padding");
    // obj 2: 70 KiB data blob (pushes subsequent object offsets > 0xFFFF, requiring 3-byte offsets!)
    offsets.push(buf.len() as u32);
    let blob_len: u32 = 70 * 1024;
    buf.push(0x4F);
    buf.push(0x12);
    buf.extend_from_slice(&blob_len.to_be_bytes());
    buf.extend(std::iter::repeat_n(0x42u8, blob_len as usize));

    // obj 3..=8 placed past 64 KiB
    push_ascii(&mut buf, &mut offsets, "Label");
    push_ascii(&mut buf, &mut offsets, "dev.nsh.bplist-24bit");
    push_ascii(&mut buf, &mut offsets, "Program");
    push_ascii(&mut buf, &mut offsets, "/usr/bin/true");
    push_ascii(&mut buf, &mut offsets, "RunAtLoad");
    offsets.push(buf.len() as u32);
    buf.push(0x09); // true

    let offset_table_offset = buf.len() as u64;
    assert!(offset_table_offset > 0xFFFF, "offsets must exceed 16-bit range");
    for &off in &offsets {
        push_be24(&mut buf, off);
    }
    // 32-byte trailer: offset_int_size = 3, object_ref_size = 3
    buf.extend_from_slice(&[0u8; 6]);
    buf.push(3);
    buf.push(3);
    buf.extend_from_slice(&(offsets.len() as u64).to_be_bytes());
    buf.extend_from_slice(&0u64.to_be_bytes());
    buf.extend_from_slice(&offset_table_offset.to_be_bytes());

    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());
    let plist_path = store.entry_path("dev.nsh.bplist-24bit").expect("path");
    atomic_write(&plist_path, &buf).expect("write 24-bit bplist");

    // Cross-verify with independent Python plistlib when available on host.
    if let Ok(py_out) = std::process::Command::new("python3")
        .args([
            "-c",
            "import plistlib, sys; d = plistlib.load(open(sys.argv[1], 'rb')); assert d['Label'] == 'dev.nsh.bplist-24bit' and d['RunAtLoad'] is True",
        ])
        .arg(&plist_path)
        .output()
    {
        assert!(
            py_out.status.success(),
            "independent plistlib failed to load 24-bit bplist: {}",
            String::from_utf8_lossy(&py_out.stderr)
        );
    }

    let (_, parsed) = store
        .read_entry("dev.nsh.bplist-24bit")
        .expect("24-bit bplist00 must parse")
        .expect("present");
    assert_eq!(parsed.label, "dev.nsh.bplist-24bit");
    assert_eq!(parsed.program_arguments, vec!["/usr/bin/true".to_owned()]);
    assert!(parsed.run_at_load);
    assert!(parsed.is_enabled());

    // Truncating the 3-byte offset table must still be rejected with EINVAL.
    let mut truncated = buf.clone();
    truncated.remove(offset_table_offset as usize);
    let trunc_path = store.entry_path("dev.nsh.bplist-24bit-trunc").expect("path");
    atomic_write(&trunc_path, &truncated).expect("write truncated");
    assert_eq!(
        store
            .read_entry("dev.nsh.bplist-24bit-trunc")
            .expect_err("truncated 24-bit offset table must fail")
            .code(),
        "EINVAL"
    );
}

#[test]
fn macos_plist_path_state_false_matches_enotdir_and_rejects_eacces() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path().join("launch-agents"));
    let mid_path = dir.path().join("mid");
    let child_path = mid_path.join("child");

    // 1. Intermediate path is a regular file -> ENOTDIR -> child definitely does not exist -> PathState=false matches!
    std::fs::write(&mid_path, b"regular file").expect("write regular file");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Label</key><string>dev.nsh.enotdir-ps</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>KeepAlive</key><dict>
    <key>PathState</key><dict>
      <key>{}</key><false/>
    </dict>
  </dict>
</dict></plist>"#,
        child_path.display()
    );
    let plist_path = store.entry_path("dev.nsh.enotdir-ps").expect("path");
    atomic_write(&plist_path, xml.as_bytes()).expect("write plist");
    let (_, parsed) = store
        .read_entry("dev.nsh.enotdir-ps")
        .expect("read plist")
        .expect("present");
    assert!(parsed.is_enabled(), "PathState=false must match <regular-file>/child (ENOTDIR)");

    // 2. Replace intermediate path with an unsearchable 000 directory (non-root Unix) -> EACCES -> must NOT match!
    #[cfg(unix)]
    if !rustix::process::geteuid().is_root() {
        use std::os::unix::fs::PermissionsExt;

        std::fs::remove_file(&mid_path).expect("remove regular file");
        std::fs::create_dir(&mid_path).expect("create dir");
        std::fs::write(&child_path, b"secret").expect("create child");
        std::fs::set_permissions(&mid_path, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");
        let enabled = parsed.is_enabled();
        std::fs::set_permissions(&mid_path, std::fs::Permissions::from_mode(0o700)).expect("restore 700");
        assert!(!enabled, "PathState=false must not match under EACCES");
    }
}

#[test]
fn macos_bplist00_overlapping_container_amplification_rejected_and_large_valid_containers_parsed() {
    use libautostart::MAX_ENTRY_FILE_BYTES;

    let dir = tempfile::tempdir().expect("tempdir");
    let store = LaunchAgentStore::with_dir(dir.path());

    // 1. Overlapping 33-level `0xDF` dictionary (~128 KiB on disk): each dict claims 30,000 pairs
    // pointing into overlapping trailing bytes; must be rejected immediately with EINVAL without
    // pre-allocating ~150 MiB.
    {
        let levels: usize = 33;
        let dict_count: u16 = 30_000;
        let mut buf = Vec::from(*b"bplist00");
        let mut offsets: Vec<u32> = Vec::new();

        // obj 0: short key string "k"
        offsets.push(buf.len() as u32);
        buf.extend_from_slice(b"\x51k");

        // objs 1..=levels: overlapping 0xDF dicts (header = 4 bytes + 1st key ref (0) + ...).
        // Each dict overlaps the next dicts and a shared 60,000-byte trailing ref pool!
        // Specifically, place each dict header + first pair right before a shared 60,000-byte zero block.
        // Wait: in bplist00 dict layout is `[key_0..key_{N-1}, val_0..val_{N-1}]`.
        // To make key_0 = obj 0 ("k") and val_0 = next_dict (lvl + 1):
        // Place each dict at offset = base + lvl * 4; put `0xDF 0x11 <count_hi> <count_lo>` at offset,
        // wait: overlapping headers mean each header's bytes sit inside earlier dicts' key refs,
        // so let's give each of the 33 dicts its own 4-byte header + key_0=0, then overlap the shared
        // region starting right after! Actually, even simpler and 100% valid bplist00 layout:
        // If we put 33 dicts consecutively where dict i starts at `start_i` and has `val_0 = i+1`:
        // At `start_i + 4`: key_0 = 0, then `count - 1` zero bytes (key refs = 0), then val_0 = i+1...
        // Wait: if dict i+1 starts at `start_i + 4 + count`? No, we want file size ~128 KiB!
        // Put 33 small dicts? No: `count = 30_000` with 1-byte refs needs `2 * 30_000 = 60_000` bytes!
        // With overlapping dicts: dict `i` starts at `base + i * 8` (only 8 bytes apart!):
        // Wait: dict `i` has `key_0` at `start_i + 4`, and `val_0` at `start_i + 4 + count`.
        // So if `base_vals = base + 4 + count`, then `val_0` of dict `i` is at `base_vals + i * 8`!
        // Each `start_i` has 8 bytes: `[0xDF, 0x11, hi, lo, 0, 0, 0, 0]` (key_0 = 0!),
        // and at `base_vals + i * 8` we put `(i + 1) as u8` (so dict i's val_0 points to dict i+1!)
        // Total payload size = `levels * 8 + 2 * count` ≈ 60 KiB (< 128 KiB)!
        let count_usize = usize::from(dict_count);
        let base = buf.len();
        let val_base = base + 4 + count_usize;
        let payload_end = val_base + levels * 8 + count_usize;
        buf.resize(payload_end, 0u8);
        for lvl in 0..levels {
            let start = base + lvl * 8;
            offsets.push(start as u32);
            buf[start] = 0xDF;
            buf[start + 1] = 0x11;
            buf[start + 2..start + 4].copy_from_slice(&dict_count.to_be_bytes());
            buf[start + 4] = 0; // key_0 = obj 0 ("k")
            // val_0 for dict `lvl` is at `start + 4 + count_usize` = `val_base + lvl * 8`
            let next_obj = if lvl + 1 < levels {
                (1 + lvl + 1) as u8
            } else {
                0u8
            };
            buf[start + 4 + count_usize] = next_obj;
        }

        let offset_table_offset = buf.len() as u64;
        for &off in &offsets {
            buf.extend_from_slice(&off.to_be_bytes());
        }
        buf.extend_from_slice(&[0u8; 6]);
        buf.push(4); // offset_int_size = 4
        buf.push(1); // object_ref_size = 1
        buf.extend_from_slice(&(offsets.len() as u64).to_be_bytes());
        buf.extend_from_slice(&1u64.to_be_bytes()); // top_object = obj 1 (dict 0)
        buf.extend_from_slice(&offset_table_offset.to_be_bytes());

        assert!(buf.len() <= 132 * 1024 && buf.len() < MAX_ENTRY_FILE_BYTES);
        let path = store.entry_path("dev.nsh.bplist-overlap-dict").expect("path");
        atomic_write(&path, &buf).expect("write overlapping dict bplist");
        assert_eq!(
            store
                .read_entry("dev.nsh.bplist-overlap-dict")
                .expect_err("overlapping dict bomb must fail with EINVAL")
                .code(),
            "EINVAL"
        );
    }

    // 2. Overlapping 33-level `0xAF` array (~60 KiB on disk): each array claims 50,000 elements
    // pointing into overlapping bytes; must be rejected immediately with EINVAL.
    {
        let levels: usize = 33;
        let arr_count: u16 = 50_000;
        let mut buf = Vec::from(*b"bplist00");
        let mut offsets: Vec<u32> = Vec::new();

        // obj 0: bool true
        offsets.push(buf.len() as u32);
        buf.push(0x09);

        let base = buf.len();
        let payload_end = base + levels * 5 + usize::from(arr_count);
        buf.resize(payload_end, 0u8);
        for lvl in 0..levels {
            let start = base + lvl * 5;
            offsets.push(start as u32);
            buf[start] = 0xAF;
            buf[start + 1] = 0x11;
            buf[start + 2..start + 4].copy_from_slice(&arr_count.to_be_bytes());
            // element 0 points to next overlapping array
            buf[start + 4] = if lvl + 1 < levels {
                (1 + lvl + 1) as u8
            } else {
                0u8
            };
        }

        let offset_table_offset = buf.len() as u64;
        for &off in &offsets {
            buf.extend_from_slice(&off.to_be_bytes());
        }
        buf.extend_from_slice(&[0u8; 6]);
        buf.push(4);
        buf.push(1);
        buf.extend_from_slice(&(offsets.len() as u64).to_be_bytes());
        buf.extend_from_slice(&1u64.to_be_bytes());
        buf.extend_from_slice(&offset_table_offset.to_be_bytes());

        assert!(buf.len() < 128 * 1024);
        let path = store.entry_path("dev.nsh.bplist-overlap-array").expect("path");
        atomic_write(&path, &buf).expect("write overlapping array bplist");
        assert_eq!(
            store
                .read_entry("dev.nsh.bplist-overlap-array")
                .expect_err("overlapping array bomb must fail with EINVAL")
                .code(),
            "EINVAL"
        );
    }

    // 3. Valid control: bplist00 with >64 elements (300-arg ProgramArguments + 250-key EnvironmentVariables)
    // parses cleanly when Vec grows beyond the 64-element initial capacity cap.
    {
        let mut buf = Vec::from(*b"bplist00");
        let mut offsets: Vec<u32> = Vec::new();

        let push_ascii = |buf: &mut Vec<u8>, offsets: &mut Vec<u32>, s: &str| -> u16 {
            let idx = offsets.len() as u16;
            offsets.push(buf.len() as u32);
            if s.len() < 0x0F {
                buf.push(0x50 | (s.len() as u8));
            } else {
                buf.push(0x5F);
                buf.push(0x10);
                buf.push(s.len() as u8);
            }
            buf.extend_from_slice(s.as_bytes());
            idx
        };

        let k_label = push_ascii(&mut buf, &mut offsets, "Label");
        let v_label = push_ascii(&mut buf, &mut offsets, "dev.nsh.bplist-large-valid");
        let k_pa = push_ascii(&mut buf, &mut offsets, "ProgramArguments");
        let k_ral = push_ascii(&mut buf, &mut offsets, "RunAtLoad");
        let v_true = offsets.len() as u16;
        offsets.push(buf.len() as u32);
        buf.push(0x09);
        let k_env = push_ascii(&mut buf, &mut offsets, "EnvironmentVariables");

        let mut pa_refs = Vec::with_capacity(300);
        pa_refs.push(push_ascii(&mut buf, &mut offsets, "/usr/bin/true"));
        for i in 1..300 {
            pa_refs.push(push_ascii(&mut buf, &mut offsets, &format!("--arg-{i}")));
        }
        let v_pa = offsets.len() as u16;
        offsets.push(buf.len() as u32);
        buf.push(0xAF);
        buf.push(0x11);
        buf.extend_from_slice(&(pa_refs.len() as u16).to_be_bytes());
        for r in &pa_refs {
            buf.extend_from_slice(&r.to_be_bytes());
        }

        let mut env_keys = Vec::with_capacity(250);
        let mut env_vals = Vec::with_capacity(250);
        for i in 0..250 {
            env_keys.push(push_ascii(&mut buf, &mut offsets, &format!("KEY_{i}")));
            env_vals.push(push_ascii(&mut buf, &mut offsets, &format!("VAL_{i}")));
        }
        let v_env = offsets.len() as u16;
        offsets.push(buf.len() as u32);
        buf.push(0xDF);
        buf.push(0x11);
        buf.extend_from_slice(&(env_keys.len() as u16).to_be_bytes());
        for r in env_keys.iter().chain(env_vals.iter()) {
            buf.extend_from_slice(&r.to_be_bytes());
        }

        let top = offsets.len() as u64;
        offsets.push(buf.len() as u32);
        buf.push(0xD4);
        for r in [k_label, k_pa, k_ral, k_env, v_label, v_pa, v_true, v_env] {
            buf.extend_from_slice(&r.to_be_bytes());
        }

        let offset_table_offset = buf.len() as u64;
        for &off in &offsets {
            buf.extend_from_slice(&off.to_be_bytes());
        }
        buf.extend_from_slice(&[0u8; 6]);
        buf.push(4); // offset_int_size
        buf.push(2); // object_ref_size
        buf.extend_from_slice(&(offsets.len() as u64).to_be_bytes());
        buf.extend_from_slice(&top.to_be_bytes());
        buf.extend_from_slice(&offset_table_offset.to_be_bytes());

        let path = store.entry_path("dev.nsh.bplist-large-valid").expect("path");
        atomic_write(&path, &buf).expect("write large valid bplist");
        let (_, parsed) = store
            .read_entry("dev.nsh.bplist-large-valid")
            .expect("large valid bplist00 must parse")
            .expect("present");
        assert_eq!(parsed.label, "dev.nsh.bplist-large-valid");
        assert_eq!(parsed.program_arguments.len(), 300);
        assert_eq!(parsed.program_arguments[0], "/usr/bin/true");
        assert_eq!(parsed.program_arguments[299], "--arg-299");
        assert!(parsed.is_enabled());
    }
}
