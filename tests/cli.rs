use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

const ARM: u32 = 0x0100_000c;
const INTEL: u32 = 0x0100_0007;
const V13: u32 = 13 << 16;
const V14_8_3: u32 = (14 << 16) | (8 << 8) | 3;

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn image(cpu: u32, kind: u32, cmd: &[u32]) -> Vec<u8> {
    let mut data = words(&[0xfeed_facf, cpu, 0, kind, 1, (cmd.len() * 4) as u32, 0, 0]);
    data.extend(words(cmd));
    data
}

fn dylib(cpu: u32, v: u32) -> Vec<u8> {
    image(cpu, 6, &[0x32, 24, 1, v, 26 << 16, 0])
}

fn fat(wide: bool) -> Vec<u8> {
    let mut header = vec![if wide { 0xcafe_babfu32 } else { 0xcafe_babe }, 2];
    for (cpu, start) in [(ARM, 128), (INTEL, 256)] {
        header.extend(if wide {
            vec![cpu, 0, 0, start, 0, 56, 7, 0]
        } else {
            vec![cpu, 0, start, 56, 7]
        });
    }
    let mut bytes: Vec<_> = header.into_iter().flat_map(u32::to_be_bytes).collect();
    bytes.resize(128, 0);
    bytes.extend(dylib(ARM, V14_8_3));
    bytes.resize(256, 0);
    bytes.extend(dylib(INTEL, V13));
    bytes
}

fn check(path: &Path, args: &[&str], code: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_macos-floor"))
        .args(args)
        .arg("--json")
        .arg(path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["exitCode"], code);
    v
}

#[test]
fn checks_the_actual_minimum_including_the_patch_not_the_sdk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("renderer.node");
    fs::write(&path, dylib(ARM, V14_8_3)).unwrap();
    let r = check(&path, &["--target", "14.8.2"], 1);
    assert_eq!(r["slices"][0]["minimum"], "14.8.3");
    assert_eq!(r["slices"][0]["arch"], "arm64");
    assert_eq!(r["slices"][0]["exceeds"], true);
    assert_eq!(check(&path, &["--target", "14.8.3"], 0)["verdict"], "ok");
    assert_eq!(check(&path, &[], 0)["target"], Value::Null);
}

#[test]
fn legacy_command_in_an_extensionless_helper() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("Contents/Helpers/My Helper");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, image(INTEL, 2, &[0x24, 16, 0x0a0d00, 0x0f0000])).unwrap();
    let r = check(d.path(), &["--target", "10.13"], 0);
    assert_eq!(r["slices"][0]["command"], "LC_VERSION_MIN_MACOSX");
    assert_eq!(r["slices"][0]["path"], "Contents/Helpers/My Helper");
    assert_eq!(r["slices"][0]["minimum"], "10.13.0");
}

#[test]
fn every_universal_slice_is_checked_for_both_table_widths() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("universal");
    for wide in [false, true] {
        fs::write(&path, fat(wide)).unwrap();
        let r = check(&path, &["--target", "13"], 1);
        assert_eq!(r["slices"].as_array().unwrap().len(), 2);
        let intel = check(&path, &["--arch", "x86_64", "--target", "13.0"], 0);
        assert_eq!(intel["slices"].as_array().unwrap().len(), 1);
        assert_eq!(intel["slices"][0]["arch"], "x86_64");
        check(&path, &["--arch", "arm64", "--target", "13.0"], 1);
    }
}

#[test]
fn an_unrelated_file_does_not_satisfy_an_architecture_request() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("asset"), b"unrelated").unwrap();
    fs::write(
        d.path().join("Example.class"),
        [0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 61],
    )
    .unwrap();
    fs::write(
        d.path().join("lib.o"),
        image(ARM, 1, &[0x32, 24, 1, V13, 0, 0]),
    )
    .unwrap();
    fs::write(
        d.path().join("ios"),
        image(ARM, 6, &[0x32, 24, 2, V13, 0, 0]),
    )
    .unwrap();
    check(d.path(), &[], 2);
    fs::write(d.path().join("game"), dylib(INTEL, V13)).unwrap();
    check(d.path(), &["--arch", "arm64"], 2);
    assert_eq!(
        check(d.path(), &[], 0)["slices"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn invalid_headers_or_unknown_targets_make_the_report_incomplete() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    fs::write(dir.join("valid"), dylib(ARM, V14_8_3)).unwrap();
    let mut extra = dylib(ARM, V13);
    extra[16..20].copy_from_slice(&0u32.to_le_bytes());
    for bad in [
        words(&[0xfeed_face]),
        image(INTEL, 2, &[0x24, 8]),
        image(INTEL, 2, &[0x32, 24, 1, V13, 0, 1]),
        image(INTEL, 2, &[0x32, 24, 1, 0, 0, 0]),
        image(ARM, 8, &[0x1b, 24, 0, 0, 0, 0]),
        image(ARM, 8, &[0x32, 0, 1, V13, 0, 0]),
        extra,
    ] {
        fs::write(dir.join("bad"), bad).unwrap();
        let r = check(dir, &["--target", "13.0"], 2);
        assert_eq!(r["verdict"], "incomplete");
        assert!(r["errors"][0].as_str().unwrap().contains("bad"));
        assert_eq!(r["slices"][0]["exceeds"], true);
    }
}

#[test]
fn malformed_universal_layouts_cannot_borrow_bytes_from_the_next_slice() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("bad");
    for (at, value) in [
        (20, 40u32),
        (8, INTEL),
        (36, 128),
        (16, 0xffff_ffff),
        (4, 0),
    ] {
        let mut bytes = fat(false);
        bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
        fs::write(&path, bytes).unwrap();
        check(&path, &[], 2);
    }
}

#[test]
fn ignore_static_archives_but_reject_unknown_universal_slices() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    fs::write(dir.join("thin.a"), b"!<arch>\n").unwrap();
    fs::write(dir.join("linked"), dylib(ARM, V13)).unwrap();
    let file = dir.join("libuniversal.a");
    let mut bytes = fat(false);
    for (size, start) in [(20, 128), (40, 256)] {
        bytes[size..size + 4].copy_from_slice(&8u32.to_be_bytes());
        bytes[start..start + 8].copy_from_slice(b"!<arch>\n");
    }
    fs::write(&file, &bytes).unwrap();
    assert_eq!(
        check(dir, &["--target", "13"], 0)["slices"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    check(&file, &[], 2);
    bytes[263] = b'?';
    fs::write(&file, bytes).unwrap();
    let report = check(dir, &[], 2);
    assert!(report["errors"][0]
        .as_str()
        .unwrap()
        .contains("libuniversal.a"));
}

#[test]
fn legacy_big_endian_32_bit_file_reports_its_minimum() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("legacy");
    let bytes: Vec<u8> = [
        0xfeed_face_u32,
        18,
        0,
        2,
        1,
        16,
        0,
        0x24,
        16,
        0x0a0501,
        0x0a0600,
    ]
    .into_iter()
    .flat_map(u32::to_be_bytes)
    .collect();
    fs::write(&path, bytes).unwrap();
    let r = check(&path, &["--target", "10.5"], 1);
    assert_eq!(r["slices"][0]["arch"], "ppc");
    assert_eq!(r["slices"][0]["minimum"], "10.5.1");
}

#[test]
fn a_second_platform_does_not_override_a_macos_target() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("both");
    let mut bytes = image(
        ARM,
        6,
        &[0x32, 24, 1, V13, 0, 0, 0x32, 24, 6, V14_8_3, 0, 0],
    );
    bytes[16..20].copy_from_slice(&2u32.to_le_bytes());
    fs::write(&path, bytes).unwrap();
    assert_eq!(
        check(&path, &["--target", "13"], 0)["slices"][0]["minimum"],
        "13.0.0"
    );
}

#[test]
fn bad_arguments_are_usage_errors() {
    for args in [
        ["--target", "13."],
        ["--target", "0"],
        ["--target", "14.256"],
        ["--target", "1.1.1.1"],
        ["--target", "-3"],
        ["--arch", "x86"],
        ["--json", "--json"],
        ["one", "two"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_macos-floor"))
            .args(args)
            .arg(".")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8(out.stderr).unwrap().contains("Usage:"));
    }
}

#[cfg(unix)]
#[test]
fn linked_directories_are_not_followed() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("main"), dylib(INTEL, V13)).unwrap();
    std::os::unix::fs::symlink(d.path(), d.path().join("back")).unwrap();
    assert_eq!(check(d.path(), &[], 0)["skippedLinks"], 1);
}
