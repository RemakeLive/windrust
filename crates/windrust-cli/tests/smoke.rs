//! Fixture smoke test for the native CLI adapter.

use std::process::Command;

#[test]
fn build_command_compiles_a_fixture() {
    let fixture = format!("{}/tests/fixtures/basic.html", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["build", "--pretty", "--stats", &fixture])
        .output()
        .expect("CLI binary should start");

    assert!(output.status.success(), "CLI failed: {}", String::from_utf8_lossy(&output.stderr));
    let css = String::from_utf8(output.stdout).expect("CLI CSS should be UTF-8");
    assert!(css.contains(".flex {"));
    assert!(css.contains("padding: 1rem;"));
    assert!(css.contains("@media (min-width: 768px)"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("stats:"));
}

#[test]
fn build_decodes_html_attribute_references_without_emitting_entity_fragments() {
    let fixture = format!("{}/tests/fixtures/html-reference.html", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["build", "--pretty", &fixture])
        .output()
        .expect("CLI binary should start");

    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{diagnostics}");
    assert!(diagnostics.is_empty(), "{diagnostics}");
    let css = String::from_utf8(output.stdout).expect("CLI CSS should be UTF-8");
    assert!(css.contains(".p-4 {"), "{css}");
    assert!(css.contains("hover\\:bg-red-500"), "{css}");
    assert!(css.contains(".m-2 {"), "{css}");
}

#[test]
fn build_compiles_declarative_shadow_template_utilities() {
    let fixture = format!("{}/tests/fixtures/shadow.html", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["build", "--pretty", &fixture])
        .output()
        .expect("CLI binary should start");

    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{diagnostics}");
    assert!(diagnostics.is_empty(), "{diagnostics}");
    let css = String::from_utf8(output.stdout).expect("CLI CSS should be UTF-8");
    // Utilities inside the declarative shadow template compile like unwrapped markup.
    assert!(css.contains(".bg-indigo-600 {"), "{css}");
    assert!(css.contains(".text-slate-200 {"), "{css}");
    assert!(css.contains(".rounded-xl {"), "{css}");
    assert!(css.contains(".bg-slate-50 {"), "{css}");
    // Legacy <style> contents never become utilities or diagnostics.
    assert!(!css.contains("legacy"), "{css}");
    assert!(!css.contains("m-99"), "{css}");
}

#[test]
fn compatibility_option_rejects_misspellings_and_accepts_explicit_custom_labels() {
    for command in ["explain", "validate"] {
        let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
            .args([command, "p-4", "--compatibility", "tailwind-v4", "--json"])
            .output()
            .expect("CLI binary should start");
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("unknown compatibility profile"));
    }

    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["explain", "p-4", "--compatibility", "custom:vendor.v2", "--json"])
        .output()
        .expect("CLI binary should start");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("report is JSON");
    assert_eq!(result["compatibility"], "vendor.v2");
}

#[test]
fn compatibility_option_defaults_to_the_configured_preset_label() {
    let config =
        std::env::temp_dir().join(format!("windrust-cli-profile-{}.json", std::process::id()));
    std::fs::write(&config, r#"{"preset":"tailwind-v3-subset","theme":{"spacing":{"4":"2rem"}}}"#)
        .expect("fixture is writable");

    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["explain", "p-4", "--json", "--config"])
        .arg(&config)
        .output()
        .expect("CLI binary should start");
    std::fs::remove_file(&config).expect("fixture is removed");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("report is JSON");
    assert_eq!(result["compatibility"], "tailwind-v3-like");
    assert_eq!(result["css"], ".p-4{padding:2rem;}");
}

#[test]
fn config_file_changes_theme_and_output_mode() {
    let fixture = format!("{}/tests/fixtures/basic.html", env!("CARGO_MANIFEST_DIR"));
    let config = format!("{}/tests/fixtures/custom.json", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["build", "--config", &config, &fixture])
        .output()
        .expect("CLI binary should start");

    assert!(output.status.success(), "CLI failed: {}", String::from_utf8_lossy(&output.stderr));
    let css = String::from_utf8(output.stdout).expect("CLI CSS should be UTF-8");
    assert!(css.contains("background-color: #123456;"));
    assert!(css.contains(".hover\\:bg-red-500:hover"));
}

#[test]
fn build_command_uses_swc_for_tsx_helpers() {
    let fixture = format!("{}/tests/fixtures/basic.tsx", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["build", "--minify", &fixture])
        .output()
        .expect("CLI binary should start");

    assert!(output.status.success(), "CLI failed: {}", String::from_utf8_lossy(&output.stderr));
    let css = String::from_utf8(output.stdout).expect("CLI CSS should be UTF-8");
    assert!(css.contains(".flex{display:flex;}"));
    assert!(css.contains(".p-4{padding:1rem;}"));
}

#[test]
fn builds_do_not_turn_unknown_star_variants_into_unconditional_utilities() {
    let root = tempfile::tempdir().unwrap();
    for (name, source) in [
        ("input.html", r#"<div class="*:p-4 flex"></div>"#),
        ("input.vue", r#"<template><div class="*:p-4 flex"></div></template>"#),
        ("input.tsx", r#"const card = <div className="*:p-4 flex" />;"#),
    ] {
        let input = root.path().join(name);
        std::fs::write(&input, source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
            .args(["build", "--minify", "--stats"])
            .arg(input)
            .output()
            .expect("CLI binary should start");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{name}: the unknown variant must produce a diagnostic");
        assert!(output.stdout.is_empty(), "{name}: a failed build must not write CSS");
        assert!(stderr.contains("unknown variant `*` [variant.unknown]"), "{name}: {stderr}");
        assert!(stderr.contains("rules_generated=1 "), "{name}: only flex may resolve: {stderr}");
    }
}

#[test]
fn root_and_subcommand_help_exit_successfully_on_stdout() {
    let cases: &[(&[&str], &str)] = &[
        (&["-h"], "Usage: windrust"),
        (&["--help"], "Usage: windrust"),
        (&["build", "--help"], "Usage: windrust build"),
        (&["explain", "-h"], "Usage: windrust explain"),
        (&["help", "watch"], "Usage: windrust watch"),
        (&["merge", "-m-2", "--help"], "Usage: windrust merge"),
    ];
    for &(args, usage) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
            .args(args)
            .output()
            .expect("CLI binary should start");
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains(usage));
        assert!(output.stderr.is_empty(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }
}

#[test]
fn version_flags_report_the_package_version() {
    for flag in ["--version", "-V"] {
        let output = Command::new(env!("CARGO_BIN_EXE_windrust")).arg(flag).output().unwrap();
        assert!(output.status.success(), "{flag}: {}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim_end(),
            concat!("windrust ", env!("CARGO_PKG_VERSION"))
        );
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn mistyped_commands_report_usage_errors() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .current_dir(root.path())
        .arg("buld")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("unrecognized subcommand 'buld'"), "{error}");
    assert!(error.contains("'build'"), "{error}");
}

#[test]
fn implicit_build_accepts_paths_and_build_flags() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("basic.html"), "<div class=\"flex\"></div>").unwrap();

    let cli = env!("CARGO_BIN_EXE_windrust");
    for args in [&["src"][..], &["src/basic.html"][..], &["--input", "src"][..]] {
        let output = Command::new(cli).current_dir(root.path()).args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("display:flex;"));
    }
    for path in ["missing.html", "./missing-directory"] {
        let output = Command::new(cli).current_dir(root.path()).arg(path).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stderr).contains(path.trim_start_matches("./")));
    }
}

#[test]
fn negative_utilities_remain_operands_when_followed_by_flags() {
    for command in ["explain", "validate"] {
        let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
            .args([command, "-mt-4", "--json"])
            .output()
            .expect("CLI binary should start");
        assert!(output.status.success(), "{command}: {}", String::from_utf8_lossy(&output.stderr));
        let report: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("JSON report");
        assert_eq!(report["candidate"], "-mt-4");
    }

    let config = format!("{}/tests/fixtures/custom.json", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["merge", "-m-2", "p-4", "--config", &config])
        .output()
        .expect("CLI binary should start");
    assert!(output.status.success(), "CLI failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "-m-2 p-4");
}

#[test]
fn invalid_explanations_return_failure_with_the_report() {
    for command in ["explain", "validate"] {
        let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
            .args([command, "p-[]", "--json"])
            .output()
            .expect("CLI binary should start");
        assert_eq!(output.status.code(), Some(1));
        let report: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("JSON report");
        assert_eq!(report["candidate"], "p-[]");
        assert!(report["diagnostics"].as_array().is_some_and(|items| !items.is_empty()));
        if command == "validate" {
            assert_eq!(report["valid"], false);
        }
    }
}

#[test]
fn capabilities_rejects_conflicting_output_flags() {
    let directory = std::env::temp_dir().join(format!("windrust-cli-flags-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["capabilities", "--full", "--output-dir"])
        .arg(&directory)
        .output()
        .expect("CLI binary should start");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!directory.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be used with"));
}

#[test]
fn watch_rejects_a_zero_polling_interval() {
    let fixture = format!("{}/tests/fixtures/basic.html", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .args(["watch", "--once", "--interval-ms", "0", &fixture])
        .output()
        .expect("CLI binary should start");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("--interval-ms"));
    assert!(error.contains("0 is not in"));
}

#[test]
fn unsupported_explicit_input_reports_its_path_and_exits_unsuccessfully() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("template.htmll");
    std::fs::write(&file, "<div></div>").unwrap();
    let output =
        Command::new(env!("CARGO_BIN_EXE_windrust")).arg("build").arg(file).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("template.htmll"));
}

#[cfg(unix)]
#[test]
fn closing_the_capabilities_pipe_early_is_a_clean_exit() {
    use std::process::Stdio;
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = Command::new(env!("CARGO_BIN_EXE_windrust"))
        .arg("capabilities")
        .stdout(Stdio::from(writer))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn separates_usage_errors_from_candidate_diagnostics() {
    let cli = env!("CARGO_BIN_EXE_windrust");
    assert_eq!(Command::new(cli).arg("build").output().unwrap().status.code(), Some(2));
    assert_eq!(
        Command::new(cli).args(["explain", "x-no-such-utility"]).output().unwrap().status.code(),
        Some(1)
    );
}

#[test]
fn explain_and_build_accept_warning_only_browser_diagnostics() {
    let root = tempfile::tempdir().expect("create test directory");
    let config = root.path().join("config.json");
    let source = root.path().join("index.html");
    let cli = env!("CARGO_BIN_EXE_windrust");
    std::fs::write(&config, r#"{"browserTarget":"legacy"}"#).expect("write config");
    std::fs::write(&source, r#"<div class="field-sizing-content"></div>"#).expect("write source");

    let explanation = Command::new(cli)
        .args(["explain", "field-sizing-content", "--json", "--config"])
        .arg(&config)
        .output()
        .expect("explain should start");
    assert!(explanation.status.success());
    let result: serde_json::Value =
        serde_json::from_slice(&explanation.stdout).expect("report is JSON");
    assert!(result["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["severity"] == "warning"));

    let validation = Command::new(cli)
        .args(["validate", "field-sizing-content", "--json", "--config"])
        .arg(&config)
        .output()
        .expect("validate should start");
    assert!(validation.status.success(), "{}", String::from_utf8_lossy(&validation.stderr));
    let result: serde_json::Value =
        serde_json::from_slice(&validation.stdout).expect("validation report is JSON");
    assert_eq!(result["valid"], true);
    assert!(result["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["severity"] == "warning"));

    let build = Command::new(cli)
        .args(["build", "--config"])
        .arg(&config)
        .arg(&source)
        .output()
        .expect("build should start");
    assert!(build.status.success());
    assert!(String::from_utf8_lossy(&build.stderr).contains("browser.unsupported"));
    assert!(String::from_utf8_lossy(&build.stdout).contains("field-sizing:content"));
}

#[cfg(unix)]
#[test]
fn linked_source_discovered_during_directory_scan_warns_on_stderr() {
    use std::{fs, os::unix::fs::symlink};

    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("sources");
    fs::create_dir(&directory).unwrap();
    let target = temp.path().join("page.html");
    fs::write(&target, r#"<div class="flex"></div>"#).unwrap();
    let alias = directory.join("linked.html");
    symlink(&target, &alias).unwrap();

    let discovered =
        Command::new(env!("CARGO_BIN_EXE_windrust")).arg("build").arg(&directory).output().unwrap();
    assert!(discovered.status.success());
    assert!(!String::from_utf8_lossy(&discovered.stdout).contains(".flex{"));
    let notice = String::from_utf8_lossy(&discovered.stderr);
    assert!(notice.contains("skipped linked source") && notice.contains("linked.html"), "{notice}");

    let explicit =
        Command::new(env!("CARGO_BIN_EXE_windrust")).arg("build").arg(&alias).output().unwrap();
    assert!(explicit.status.success(), "{}", String::from_utf8_lossy(&explicit.stderr));
    assert!(String::from_utf8_lossy(&explicit.stdout).contains(".flex{display:flex;}"));
}
