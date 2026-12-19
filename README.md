# macos-floor

[![CI](https://github.com/peakoshi/macos-floor/actions/workflows/ci.yml/badge.svg)](https://github.com/peakoshi/macos-floor/actions/workflows/ci.yml)

Find the binary that raised a Mac app's minimum OS version. Check a single executable or walk an unpacked release, including nested helpers, frameworks, dylibs and native Node add-ons. Runs on Linux, Windows and macOS without starting the app.

A universal app can declare macOS 13 for its main executable and still ship a helper built for 14.8.3. Check the folder you plan to distribute.

```sh
macos-floor --target 13.0 "My App.app"
```

```text
HIGH  arm64    macOS 14.8.3    "Contents/Frameworks/audio.dylib"
  ok  x86_64   macOS 10.13.0   "Contents/Frameworks/legacy.dylib"
  ok  arm64    macOS 13.0.0    "Contents/Frameworks/ui.dylib"
exceeds (3 slices, 1 above macOS 13.0.0, 0 symlinks skipped)
```

Here the audio library exceeds the target. Check its build settings or use a compatible build of that dependency. Run the check again on the assembled app.

## Install

Install from [crates.io](https://crates.io/crates/macos-floor) with Rust 1.85 or later.

```sh
cargo install --locked macos-floor
macos-floor --version
```

To check an unpacked app in GitHub Actions, add a step after packaging on a runner with Cargo. The step fails if the scan is incomplete or any slice requires a newer OS.

```yaml
- name: Check macOS 13 support
  run: |
    cargo install --locked macos-floor --version '=0.1.0'
    macos-floor --target 13.0 "dist/My App.app"
```

To work from a source checkout, run these commands at the repository root.

```sh
cargo run --locked -- --help
cargo test --locked
```

## Check a release

```sh
# Report recorded minimums without enforcing a version.
macos-floor dist/

# Apply different support policies for Intel and Apple silicon.
macos-floor --arch x86_64 --target 12 dist/
macos-floor --arch arm64 --target 14 dist/

# Save relative paths and per-slice results for CI.
macos-floor --json --target 13.4 dist/ > report.json
```

Use a single file or directory. Versions accept one to three numeric components. Missing components default to zero. Each architecture in a universal binary is a slice. An architecture filter selects matching slices across the tree. It does not require every binary to contain that architecture.

- **Exit 0** means the scan found at least one matching slice and none exceeded the target. Without a target it means a complete report.
- **Exit 1** means at least one recorded minimum exceeds the target.
- **Exit 2** means the scan was incomplete, no matching binaries were found, or the arguments were invalid. An incomplete scan takes priority over exit 1. JSON retains any known violations. Usage errors go to stderr.

The JSON report has `schemaVersion: 1`, `verdict` (`ok`, `exceeds` or `incomplete`), `exitCode`, `target`, `arch`, `slices`, `errors` and `skippedLinks`. Each slice reports the relative path, CPU family, recorded minimum, load command and whether it exceeds the target.

## Scope

- Reads the macOS `minos` field of `LC_BUILD_VERSION` or the legacy `LC_VERSION_MIN_MACOSX` command. The SDK version can be much newer. See [Apple's Mach-O definitions](https://github.com/apple-oss-distributions/xnu/blob/main/EXTERNAL_HEADERS/mach-o/loader.h).
- Checks executable, dynamic library and plug-in images. Handles thin Mach-O files and standard big-endian universal tables with 32-bit or 64-bit offsets. Reads headers and load commands without loading large payloads. Limits are 64 slices per file and 16 MiB of load commands per slice.
- Skips symbolic links, Windows reparse points, unrelated resources, object files and other Apple platforms. Pass the real directory or file. Unpack archives first. Static libraries, embedded archives and disk images are outside scope.
- This is a metadata check. A high minimum in an optional plug-in may be intentional. The tool does not determine which files load at runtime, check system API availability, evaluate `Info.plist`, or guarantee launch on an older Mac. Test on the oldest OS you support.

Mac Catalyst-only images and kernel extensions are outside scope. A linked image without deployment metadata makes the scan incomplete. Architecture names group CPU subtypes together, so arm64e also appears under arm64. The CLI is the supported interface. The Rust library API is experimental.

## License

MIT or Apache-2.0, at your option.
