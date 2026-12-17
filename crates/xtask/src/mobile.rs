//! Android emulator and iOS simulator discovery, creation, and boot helpers.
//!
//! The functions that run `adb`, `emulator`, `avdmanager`, or `xcrun` stay thin.
//! Parsing their output and deciding what to do with it happens in pure functions that the unit tests cover.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use cli_tools_xtask::{
    CommandOutput, CommandSpec, TaskActionResult, TaskContext, find_command, require_command, run_capture,
};

/// How long the Android test emulator may take to boot, in seconds.
const EMULATOR_BOOT_SECONDS: u32 = 180;

/// The name of the dedicated Android test AVD, which also prefixes the names of other usable test AVDs.
const TEST_AVD_NAME: &str = "Fieldlog_UI_Tests";

/// The name of the dedicated iOS test simulator.
const TEST_SIMULATOR_NAME: &str = "Fieldlog Tests";

/// The identifier prefix of the iOS simulator runtimes.
const IOS_RUNTIME_PREFIX: &str = "com.apple.CoreSimulator.SimRuntime.iOS-";

#[derive(Debug, Deserialize)]
struct SimulatorRuntimes {
    runtimes: Vec<SimulatorRuntime>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SimulatorRuntime {
    identifier: String,
    version: String,
    is_available: bool,
    #[serde(default)]
    supported_device_types: Vec<SimulatorDeviceType>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SimulatorDeviceType {
    identifier: String,
    product_family: String,
}

#[derive(Debug, Deserialize)]
struct SimulatorDevices {
    devices: BTreeMap<String, Vec<SimulatorDevice>>,
}

#[derive(Debug, Deserialize)]
struct SimulatorDevice {
    udid: String,
    name: String,
}

/// The iOS runtime and iPhone device type to create the dedicated test simulator with.
#[derive(Debug, PartialEq, Eq)]
struct SimulatorTarget {
    runtime: String,
    device_type: String,
}

/// The hosts that each have their own default Android SDK directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostOs {
    MacOs,
    Windows,
    Other,
}

impl HostOs {
    const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Other
        }
    }
}

/// Resolve `ANDROID_HOME` using environment variables or platform-default SDK paths.
#[must_use]
pub fn resolve_android_home() -> Option<PathBuf> {
    android_home(HostOs::current(), |name| std::env::var_os(name), Path::is_dir)
}

/// Validate or boot the dedicated `Fieldlog_UI_Tests` Android emulator and record its serial.
///
/// # Errors
///
/// Returns an error if the Android SDK, emulator, system image, or booted API 26–35 AVD is unavailable.
pub fn prepare_android_emulator(context: &TaskContext, log_path: &Path) -> Result<TaskActionResult> {
    if context.dry_run {
        let serial = env_setting("FIELDLOG_ANDROID_TEST_SERIAL").unwrap_or_else(|| "emulator-5554".to_owned());
        context.set_variable("ANDROID_SERIAL", vec![serial]);
        return Ok(TaskActionResult::DryRun);
    }

    let android_home = resolve_android_home()
        .ok_or_else(|| anyhow::anyhow!("Android SDK not found. Install platform-tools and set ANDROID_HOME."))?;
    let adb = installed_tool(
        sdk_binary(&android_home.join("platform-tools/adb")),
        "Android adb",
        "Install platform-tools and set ANDROID_HOME.",
    )?;

    let serial = match env_setting("FIELDLOG_ANDROID_TEST_SERIAL") {
        Some(explicit) => explicit,
        None => select_or_boot_android_emulator(&android_home, &adb, context, log_path)?,
    };
    require_emulator_serial(&serial)?;

    let avd_name = require_test_avd_name(&serial, query_avd_name(&adb, &serial, &context.repo_root)?)?;
    let boot_completed = adb_shell_getprop(&adb, &serial, "sys.boot_completed", &context.repo_root)?;
    require_booted(&serial, &boot_completed)?;
    let api_raw = adb_shell_getprop(&adb, &serial, "ro.build.version.sdk", &context.repo_root)?;
    require_supported_api(&serial, &api_raw)?;

    context.log_note(log_path, &format!("Using Android test emulator {avd_name}: {serial}"))?;
    context.set_variable("ANDROID_SERIAL", vec![serial]);
    Ok(TaskActionResult::Passed)
}

/// Validate, create if needed, and boot the dedicated `Fieldlog Tests` iOS simulator on macOS.
///
/// # Errors
///
/// Returns an error if Xcode tools, an iOS simulator runtime, or the dedicated simulator is unavailable.
pub fn prepare_ios_simulator(context: &TaskContext, show_ui: bool, log_path: &Path) -> Result<TaskActionResult> {
    if context.dry_run {
        let udid = env_setting("FIELDLOG_IOS_SIMULATOR_ID").unwrap_or_else(|| "SIMULATOR_UDID".to_owned());
        context.set_variable("IOS_SIMULATOR_ID", vec![udid]);
        return Ok(TaskActionResult::DryRun);
    }

    require_command("xcodebuild", None)?;
    require_command("xcodegen", None)?;
    require_command(
        "xcbeautify",
        Some("Install xcbeautify with ./scripts/setup-dev.sh or brew install xcbeautify."),
    )?;
    require_command("xcrun", None)?;

    let udid = match env_setting("FIELDLOG_IOS_SIMULATOR_ID") {
        Some(explicit) => {
            require_simulator_udid(&explicit)?;
            verify_dedicated_ios_simulator(&explicit, &context.repo_root)?;
            explicit
        }
        None => select_or_create_ios_simulator(context, log_path)?,
    };

    context.log_note(log_path, &format!("Booting Fieldlog Tests simulator ({udid})..."))?;
    let boot_command = CommandSpec::new("xcrun", &context.repo_root).args(["simctl", "bootstatus", &udid, "-b"]);
    context.run_logged(&boot_command, log_path)?;

    if show_ui {
        open_simulator_ui(&udid, context, log_path)?;
    }

    context.log_note(log_path, &format!("Using Fieldlog Tests simulator: {udid}"))?;
    context.set_variable("IOS_SIMULATOR_ID", vec![udid]);
    Ok(TaskActionResult::Passed)
}

/// The value of the environment variable `name`, or `None` when it is unset, empty, or not Unicode.
fn env_setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// The Android SDK directory from the variables `lookup` returns.
///
/// A non-empty `ANDROID_HOME` or `ANDROID_SDK_ROOT` wins as given.
/// Otherwise the default SDK directory of Android Studio on `host` counts only when `is_dir` accepts it.
fn android_home(
    host: HostOs,
    lookup: impl Fn(&str) -> Option<OsString>,
    is_dir: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let explicit = |name: &str| {
        lookup(name)
            .and_then(|value| value.into_string().ok())
            .filter(|value| !value.is_empty())
    };
    if let Some(home) = explicit("ANDROID_HOME").or_else(|| explicit("ANDROID_SDK_ROOT")) {
        return Some(PathBuf::from(home));
    }
    let default_sdk = default_android_sdk(host, &lookup)?;
    is_dir(&default_sdk).then_some(default_sdk)
}

/// The default Android SDK directory of Android Studio on `host`, from the variables `lookup` returns.
fn default_android_sdk(host: HostOs, lookup: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let directory = |name: &str| lookup(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    Some(match host {
        HostOs::MacOs => directory("HOME")?.join("Library/Android/sdk"),
        HostOs::Windows => directory("LOCALAPPDATA")?.join("Android/Sdk"),
        HostOs::Other => directory("HOME")?.join("Android/Sdk"),
    })
}

/// Return `path` when it is an existing file, or an error naming the missing tool and how to install it.
fn installed_tool(path: PathBuf, tool: &str, install_hint: &str) -> Result<PathBuf> {
    if path.is_file() {
        Ok(path)
    } else {
        bail!("{tool} not found at {}. {install_hint}", path.display())
    }
}

/// The standard output of a successful probe command, or an error saying it could not `action`.
fn successful_stdout<'a>(output: &'a CommandOutput, action: &str) -> Result<&'a str> {
    if output.success {
        Ok(&output.stdout)
    } else {
        bail!("Could not {action}: {}", output.stderr.trim())
    }
}

fn select_or_boot_android_emulator(
    android_home: &Path,
    adb: &Path,
    context: &TaskContext,
    log_path: &Path,
) -> Result<String> {
    if let Some(serial) = find_running_android_emulator(adb, None, &context.repo_root)? {
        context.log_note(
            log_path,
            &format!("Waiting for running Android test emulator {serial} to finish booting..."),
        )?;
        wait_for_android_boot(adb, &serial, None, &context.repo_root)?;
        return Ok(serial);
    }

    let avd = TEST_AVD_NAME;
    let emulator = installed_tool(
        sdk_binary(&android_home.join("emulator/emulator")),
        "Android emulator",
        "Install the emulator SDK package.",
    )?;

    let avds_output = run_capture(&CommandSpec::new(emulator.to_string_lossy(), &context.repo_root).arg("-list-avds"))?;
    let avds = successful_stdout(&avds_output, "list Android virtual devices")?;
    let avd_config = avd_config_file(|name| std::env::var_os(name), avd)
        .and_then(|config_file| std::fs::read_to_string(config_file).ok());
    if avd_needs_creation(avds, avd, avd_config.as_deref()) {
        create_android_avd(android_home, avd, context, log_path)?;
    }

    let target_dir = context.repo_root.join("target");
    std::fs::create_dir_all(&target_dir)?;
    let emulator_log_path = target_dir.join("android-test-emulator.log");
    context.log_note(
        log_path,
        &format!(
            "Starting Android test emulator {avd} (log: {})...",
            emulator_log_path.display()
        ),
    )?;
    let emulator_log = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&emulator_log_path)
        .with_context(|| format!("Failed to open {}", emulator_log_path.display()))?;
    let emulator_stderr = emulator_log.try_clone()?;

    let mut child = Command::new(&emulator)
        .args(["-avd", avd])
        .current_dir(&context.repo_root)
        .stdout(Stdio::from(emulator_log))
        .stderr(Stdio::from(emulator_stderr))
        .spawn()
        .context("Failed to launch Android test emulator")?;

    for _ in 0..EMULATOR_BOOT_SECONDS {
        let running = match find_running_android_emulator(adb, Some(avd), &context.repo_root) {
            Ok(running) => running,
            Err(error) => {
                stop_emulator(&mut child);
                return Err(error);
            }
        };
        if let Some(serial) = running {
            let boot = adb_shell_getprop(adb, &serial, "sys.boot_completed", &context.repo_root).unwrap_or_default();
            if is_boot_completed(&boot) {
                return Ok(serial);
            }
        }
        if let Ok(Some(_)) = child.try_wait() {
            bail!("Android test emulator exited. See target/android-test-emulator.log.");
        }
        std::thread::sleep(Duration::from_secs(1));
    }

    stop_emulator(&mut child);
    bail!(
        "Android test emulator did not boot within {EMULATOR_BOOT_SECONDS} seconds. See target/android-test-emulator.log."
    );
}

/// Stop an emulator this run started, so one that never booted does not keep running after the run gives up.
fn stop_emulator(emulator: &mut Child) {
    let _ = emulator.kill();
    let _ = emulator.wait();
}

/// The `config.ini` of `avd`, under `ANDROID_AVD_HOME` or else `~/.android/avd`, from the variables `lookup` returns.
fn avd_config_file(lookup: impl Fn(&str) -> Option<OsString>, avd: &str) -> Option<PathBuf> {
    lookup("ANDROID_AVD_HOME")
        .map(PathBuf::from)
        .or_else(|| lookup("HOME").map(|home| PathBuf::from(home).join(".android/avd")))
        .map(|dir| dir.join(format!("{avd}.avd/config.ini")))
}

/// Whether `avd` must be created again before booting it.
///
/// That is when `emulator -list-avds` does not list it,
/// or when its `config.ini` has the 320 pixel wide screen that the UI tests do not fit on.
fn avd_needs_creation(listed_avds: &str, avd: &str, config: Option<&str>) -> bool {
    let listed = listed_avds
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .any(|line| line == avd);
    let has_narrow_screen = config.is_some_and(|contents| {
        contents.lines().any(|line| {
            line.split_once('=')
                .is_some_and(|(key, value)| key.trim() == "hw.lcd.width" && value.trim() == "320")
        })
    });
    !listed || has_narrow_screen
}

fn create_android_avd(android_home: &Path, avd: &str, context: &TaskContext, log_path: &Path) -> Result<()> {
    let abi = android_abi(std::env::consts::ARCH)?;

    let mut image = find_installed_android_image(android_home, abi, Path::is_file);
    let avdmanager = avdmanager_path(android_home);
    let missing_packages = missing_android_packages(avdmanager.is_file(), image.is_some(), abi);

    if !missing_packages.is_empty()
        && let Some(android_cli) = find_android_cli(android_home, Path::is_file)
    {
        context.log_note(
            log_path,
            &format!(
                "Installing missing Android test SDK packages ({})...",
                missing_packages.join(" ")
            ),
        )?;
        let install_command = CommandSpec::new(android_cli.to_string_lossy(), &context.repo_root)
            .env("MSYS2_ARG_CONV_EXCL", "*")
            .args([
                "--no-metrics".to_owned(),
                format!("--sdk={}", android_home.display()),
                "sdk".to_owned(),
                "install".to_owned(),
                "--no-downgrade".to_owned(),
            ])
            .args(missing_packages);
        context.run_logged(&install_command, log_path)?;
        if image.is_none() {
            image = find_installed_android_image(android_home, abi, Path::is_file);
        }
    }

    if !avdmanager.is_file() {
        bail!("Android avdmanager not found. Install the latest Android SDK command-line tools.");
    }
    let Some(package) = image else {
        bail!("Install a native Android API 26-35 Google APIs system image in SDK Manager.");
    };

    let log_file = OpenOptions::new().create(true).append(true).open(log_path)?;
    let stderr_file = log_file.try_clone()?;
    let mut child = Command::new(&avdmanager)
        .args([
            "create",
            "avd",
            "--force",
            "--name",
            avd,
            "--package",
            &package,
            "--device",
            "medium_phone",
        ])
        .current_dir(&context.repo_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .context("Failed to run avdmanager")?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, "no");
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("Could not create the dedicated Android test AVD.");
    }
    Ok(())
}

/// The Android system image ABI that runs natively on the host architecture `arch`.
fn android_abi(arch: &str) -> Result<&'static str> {
    Ok(match arch {
        "aarch64" => "arm64-v8a",
        "x86_64" => "x86_64",
        other => bail!("Unsupported host architecture '{other}' for the Android test emulator."),
    })
}

/// The SDK packages to install before the test AVD can be created.
fn missing_android_packages(has_avdmanager: bool, has_image: bool, abi: &str) -> Vec<String> {
    let mut missing_packages = Vec::new();
    if !has_avdmanager {
        missing_packages.push("cmdline-tools/latest".to_owned());
    }
    if !has_image {
        missing_packages.push(format!("system-images/android-35/google_apis/{abi}"));
    }
    missing_packages
}

/// The package of the newest installed API 26–35 Google APIs system image for `abi`, judged by `is_file`.
fn find_installed_android_image(android_home: &Path, abi: &str, is_file: impl Fn(&Path) -> bool) -> Option<String> {
    (26_u32..=35).rev().find_map(|api| {
        let properties_path = android_home.join(format!(
            "system-images/android-{api}/google_apis/{abi}/source.properties"
        ));
        is_file(&properties_path).then(|| format!("system-images;android-{api};google_apis;{abi}"))
    })
}

/// The `android` command-line tool of the SDK when `is_file` accepts it, or else the one on `PATH`.
fn find_android_cli(android_home: &Path, is_file: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let sdk_cli = sdk_binary(&android_home.join("cmdline-tools/latest/bin/android"));
    if is_file(&sdk_cli) {
        return Some(sdk_cli);
    }
    find_command("android")
}

fn find_running_android_emulator(adb: &Path, exact_avd: Option<&str>, cwd: &Path) -> Result<Option<String>> {
    let output = run_capture(&CommandSpec::new(adb.to_string_lossy(), cwd).arg("devices"))?;
    for serial in emulator_serials(successful_stdout(&output, "list Android devices")?) {
        let Some(name) = query_avd_name(adb, serial, cwd)? else {
            continue;
        };
        if matches_test_avd(&name, exact_avd) {
            return Ok(Some(serial.to_owned()));
        }
    }
    Ok(None)
}

/// The serials of the emulators in `adb devices` output that are running or starting.
fn emulator_serials(adb_devices: &str) -> Vec<&str> {
    adb_devices
        .lines()
        .filter_map(|line| {
            let mut parts = line.trim_end_matches('\r').split_whitespace();
            let (serial, state) = (parts.next()?, parts.next()?);
            (is_emulator_serial(serial) && matches!(state, "device" | "offline" | "bootloader")).then_some(serial)
        })
        .collect()
}

/// Whether the AVD `name` is `exact_avd`, or with no `exact_avd`, any dedicated Fieldlog test AVD.
fn matches_test_avd(name: &str, exact_avd: Option<&str>) -> bool {
    exact_avd.map_or_else(|| name.starts_with(TEST_AVD_NAME), |target| name == target)
}

fn wait_for_android_boot(adb: &Path, serial: &str, mut child: Option<Child>, cwd: &Path) -> Result<()> {
    for _ in 0..EMULATOR_BOOT_SECONDS {
        let boot = adb_shell_getprop(adb, serial, "sys.boot_completed", cwd).unwrap_or_default();
        if is_boot_completed(&boot) {
            return Ok(());
        }
        if let Some(process) = child.as_mut()
            && let Ok(Some(_)) = process.try_wait()
        {
            bail!("Android test emulator exited. See target/android-test-emulator.log.");
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    bail!("Android test emulator '{serial}' did not finish booting within {EMULATOR_BOOT_SECONDS} seconds.");
}

/// Whether a `sys.boot_completed` property value says Android has finished booting.
fn is_boot_completed(value: &str) -> bool {
    value == "1"
}

fn query_avd_name(adb: &Path, serial: &str, cwd: &Path) -> Result<Option<String>> {
    let output = run_capture(&CommandSpec::new(adb.to_string_lossy(), cwd).args(["-s", serial, "emu", "avd", "name"]))?;
    Ok(avd_name(&output))
}

/// The AVD name from `adb emu avd name` output, or `None` when the command failed or printed no name.
fn avd_name(output: &CommandOutput) -> Option<String> {
    if !output.success {
        return None;
    }
    output
        .stdout
        .lines()
        .next()
        .map(|line| line.trim_end_matches('\r').trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn adb_shell_getprop(adb: &Path, serial: &str, property: &str, cwd: &Path) -> Result<String> {
    let output =
        run_capture(&CommandSpec::new(adb.to_string_lossy(), cwd).args(["-s", serial, "shell", "getprop", property]))?;
    Ok(output.stdout.trim().to_owned())
}

/// Check that `serial` names an emulator, never a physical device.
fn require_emulator_serial(serial: &str) -> Result<()> {
    if is_emulator_serial(serial) {
        Ok(())
    } else {
        bail!("Set FIELDLOG_ANDROID_TEST_SERIAL to a dedicated Fieldlog_UI_Tests emulator serial (got '{serial}').")
    }
}

/// The AVD name of the emulator `serial`, which must be a dedicated Fieldlog test AVD.
fn require_test_avd_name(serial: &str, avd_name: Option<String>) -> Result<String> {
    let avd_name =
        avd_name.ok_or_else(|| anyhow::anyhow!("Could not identify the selected Android emulator '{serial}'."))?;
    if !matches_test_avd(&avd_name, None) {
        bail!("Select a dedicated emulator whose AVD name starts with Fieldlog_UI_Tests (got '{avd_name}').");
    }
    Ok(avd_name)
}

/// Check the `sys.boot_completed` property value of the emulator `serial`.
fn require_booted(serial: &str, boot_completed: &str) -> Result<()> {
    if is_boot_completed(boot_completed) {
        Ok(())
    } else {
        bail!("The selected Android test emulator '{serial}' must be booted.")
    }
}

/// Check the `ro.build.version.sdk` property value of the emulator `serial` against the supported API levels.
fn require_supported_api(serial: &str, api_raw: &str) -> Result<()> {
    let api: u32 = api_raw
        .parse()
        .map_err(|_| anyhow::anyhow!("Could not parse Android API level '{api_raw}' from emulator '{serial}'."))?;
    if !(26..=35).contains(&api) {
        bail!(
            "Use an Android API 26-35 test emulator (got API {api}); \
             the current Espresso dependency does not support API 36 or 37."
        );
    }
    Ok(())
}

fn select_or_create_ios_simulator(context: &TaskContext, log_path: &Path) -> Result<String> {
    let repo_root = context.repo_root.as_path();
    let runtimes_output =
        run_capture(&CommandSpec::new("xcrun", repo_root).args(["simctl", "list", "runtimes", "--json"]))?;
    let target = best_ios_simulator_target(successful_stdout(
        &runtimes_output,
        "list available iOS simulator runtimes",
    )?)?;

    let devices_output =
        run_capture(&CommandSpec::new("xcrun", repo_root).args(["simctl", "list", "devices", "available", "--json"]))?;
    if let Some(existing) = existing_test_simulator(
        successful_stdout(&devices_output, "list available iOS simulators")?,
        &target.runtime,
    )? {
        return Ok(existing);
    }

    context.log_note(
        log_path,
        &format!(
            "Creating Fieldlog Tests simulator ({}, {})...",
            target.device_type, target.runtime
        ),
    )?;
    let create_output = run_capture(&CommandSpec::new("xcrun", repo_root).args([
        "simctl",
        "create",
        TEST_SIMULATOR_NAME,
        &target.device_type,
        &target.runtime,
    ]))?;
    created_simulator_udid(successful_stdout(
        &create_output,
        "create the dedicated Fieldlog Tests simulator",
    )?)
}

/// The newest available iOS runtime in `simctl list runtimes --json` output, with its first iPhone device type.
///
/// Runtimes with a numeric identifier, such as `iOS-18-2`, win over others, such as beta runtimes.
fn best_ios_simulator_target(runtimes_json: &str) -> Result<SimulatorTarget> {
    let parsed: SimulatorRuntimes =
        serde_json::from_str(runtimes_json).context("Could not parse simulator runtimes JSON")?;

    let best_runtime = parsed
        .runtimes
        .into_iter()
        .filter(|runtime| runtime.is_available && runtime.identifier.starts_with(IOS_RUNTIME_PREFIX))
        .max_by_key(|runtime| {
            let version_tuple: Vec<u32> = runtime
                .version
                .split('.')
                .map(|part| part.parse::<u32>().unwrap_or(0))
                .collect();
            (u8::from(is_numeric_ios_runtime(&runtime.identifier)), version_tuple)
        })
        .ok_or_else(|| {
            anyhow::anyhow!("Install an iOS simulator runtime in Xcode Settings > Components, then rerun the tests.")
        })?;

    let device_type = best_runtime
        .supported_device_types
        .iter()
        .find(|device_type| device_type.product_family == "iPhone")
        .map(|device_type| device_type.identifier.clone())
        .ok_or_else(|| anyhow::anyhow!("The latest iOS simulator runtime has no supported iPhone device type."))?;

    Ok(SimulatorTarget {
        runtime: best_runtime.identifier,
        device_type,
    })
}

/// Whether an iOS runtime identifier has only numeric version parts, at least two of them.
fn is_numeric_ios_runtime(identifier: &str) -> bool {
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    identifier.strip_prefix(IOS_RUNTIME_PREFIX).is_some_and(|rest| {
        let mut parts = rest.split('-');
        let first_ok = parts.next().is_some_and(is_number);
        let rest_ok = parts.clone().next().is_some() && parts.all(is_number);
        first_ok && rest_ok
    })
}

/// The UDID of the dedicated test simulator of `runtime` in `simctl list devices --json` output.
fn existing_test_simulator(devices_json: &str, runtime: &str) -> Result<Option<String>> {
    let devices: SimulatorDevices =
        serde_json::from_str(devices_json).context("Could not parse simulator devices JSON")?;
    Ok(devices
        .devices
        .get(runtime)
        .and_then(|list| list.iter().find(|device| device.name == TEST_SIMULATOR_NAME))
        .map(|device| device.udid.clone()))
}

/// The UDID that `simctl create` printed.
fn created_simulator_udid(create_stdout: &str) -> Result<String> {
    let udid = create_stdout.trim();
    if udid.is_empty() {
        bail!("xcrun simctl create returned an empty simulator UDID.");
    }
    Ok(udid.to_owned())
}

/// Check that an explicitly selected simulator id is a UDID.
fn require_simulator_udid(udid: &str) -> Result<()> {
    if is_uuid_format(udid) {
        Ok(())
    } else {
        bail!("FIELDLOG_IOS_SIMULATOR_ID must be a simulator UDID. See docs/development.md#tests.")
    }
}

fn verify_dedicated_ios_simulator(udid: &str, repo_root: &Path) -> Result<()> {
    let devices_output =
        run_capture(&CommandSpec::new("xcrun", repo_root).args(["simctl", "list", "devices", "available", "--json"]))?;
    require_dedicated_simulator(&devices_output, udid)
}

/// Check that `simctl list devices --json` output lists `udid` exactly once, as the dedicated test simulator.
fn require_dedicated_simulator(devices_output: &CommandOutput, udid: &str) -> Result<()> {
    if !devices_output.success {
        bail!("Could not list available iOS simulators.");
    }
    let devices: SimulatorDevices =
        serde_json::from_str(&devices_output.stdout).context("Could not parse simulator devices JSON")?;
    let matches = devices
        .devices
        .values()
        .flatten()
        .filter(|device| device.udid.eq_ignore_ascii_case(udid) && device.name == TEST_SIMULATOR_NAME)
        .count();
    if matches != 1 {
        bail!("The selected simulator must be an available dedicated Fieldlog Tests device.");
    }
    Ok(())
}

fn open_simulator_ui(udid: &str, context: &TaskContext, log_path: &Path) -> Result<()> {
    let developer_dir_output = run_capture(&CommandSpec::new("xcode-select", &context.repo_root).arg("-p"))?;
    let simulator_app = simulator_app(&developer_dir_output, Path::is_dir)?;
    let open_command = CommandSpec::new("open", &context.repo_root).args([
        "-a",
        &simulator_app.to_string_lossy(),
        "--args",
        "-CurrentDeviceUDID",
        udid,
    ]);
    context.run_logged(&open_command, log_path)
}

/// The simulator UI application of the Xcode that `xcode-select -p` printed, judged by `is_dir`.
///
/// Device Hub wins over the older Simulator app when the Xcode has both.
fn simulator_app(developer_dir_output: &CommandOutput, is_dir: impl Fn(&Path) -> bool) -> Result<PathBuf> {
    if !developer_dir_output.success {
        bail!("Could not locate Xcode developer directory.");
    }
    let developer_dir = PathBuf::from(developer_dir_output.stdout.trim());
    let device_hub = developer_dir.join("../Applications/DeviceHub.app");
    let simulator_app = if is_dir(&device_hub) {
        device_hub
    } else {
        developer_dir.join("Applications/Simulator.app")
    };
    if !is_dir(&simulator_app) {
        bail!("The selected Xcode has no simulator UI application.");
    }
    Ok(simulator_app)
}

fn sdk_binary(path: &Path) -> PathBuf {
    if cfg!(windows) {
        let mut os_string = path.as_os_str().to_os_string();
        os_string.push(".exe");
        PathBuf::from(os_string)
    } else {
        path.to_path_buf()
    }
}

fn avdmanager_path(android_home: &Path) -> PathBuf {
    let base = android_home.join("cmdline-tools/latest/bin/avdmanager");
    if cfg!(windows) {
        let mut os_string = base.as_os_str().to_os_string();
        os_string.push(".bat");
        PathBuf::from(os_string)
    } else {
        base
    }
}

fn is_emulator_serial(serial: &str) -> bool {
    serial
        .strip_prefix("emulator-")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_uuid_format(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    let expected = [8_usize, 4, 4, 4, 12];
    parts.len() == expected.len()
        && parts
            .iter()
            .zip(expected)
            .all(|(part, length)| part.len() == length && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const RUNTIMES_JSON: &str = r#"{
      "runtimes": [
        {
          "identifier": "com.apple.CoreSimulator.SimRuntime.iOS-17-5",
          "version": "17.5",
          "isAvailable": true,
          "supportedDeviceTypes": [
            {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-15", "productFamily": "iPhone"}
          ]
        },
        {
          "identifier": "com.apple.CoreSimulator.SimRuntime.iOS-18-10",
          "version": "18.10",
          "isAvailable": true,
          "supportedDeviceTypes": [
            {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPad-Air-11-inch-M2", "productFamily": "iPad"},
            {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-16", "productFamily": "iPhone"},
            {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-16-Pro", "productFamily": "iPhone"}
          ]
        },
        {
          "identifier": "com.apple.CoreSimulator.SimRuntime.iOS-18-2",
          "version": "18.2",
          "isAvailable": true,
          "supportedDeviceTypes": [
            {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-16e", "productFamily": "iPhone"}
          ]
        },
        {
          "identifier": "com.apple.CoreSimulator.SimRuntime.iOS-26-0-beta",
          "version": "26.0",
          "isAvailable": true,
          "supportedDeviceTypes": [
            {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17", "productFamily": "iPhone"}
          ]
        },
        {
          "identifier": "com.apple.CoreSimulator.SimRuntime.iOS-27-0",
          "version": "27.0",
          "isAvailable": false,
          "supportedDeviceTypes": [
            {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-18", "productFamily": "iPhone"}
          ]
        },
        {
          "identifier": "com.apple.CoreSimulator.SimRuntime.tvOS-28-0",
          "version": "28.0",
          "isAvailable": true,
          "supportedDeviceTypes": [
            {"identifier": "com.apple.CoreSimulator.SimDeviceType.Apple-TV-4K-3rd-generation-4K", "productFamily": "Apple TV"}
          ]
        }
      ]
    }"#;

    const DEVICES_JSON: &str = r#"{
      "devices": {
        "com.apple.CoreSimulator.SimRuntime.iOS-17-5": [
          {"udid": "11111111-2222-3333-4444-555555555555", "name": "Fieldlog Tests", "state": "Shutdown", "isAvailable": true}
        ],
        "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [
          {"udid": "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE", "name": "iPhone 16e", "state": "Booted", "isAvailable": true},
          {"udid": "0F9A2C4E-6B8D-4E1F-9A3C-5D7E9F1B3C5D", "name": "Fieldlog Tests", "state": "Shutdown", "isAvailable": true}
        ]
      }
    }"#;

    fn output(success: bool, stdout: &str, stderr: &str) -> CommandOutput {
        CommandOutput {
            success,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
        }
    }

    fn error_text(result: Result<impl std::fmt::Debug>) -> String {
        format!("{:#}", result.unwrap_err())
    }

    fn only(set: &'static str, value: &'static str) -> impl Fn(&str) -> Option<OsString> {
        move |name: &str| (name == set).then(|| OsString::from(value))
    }

    fn existing(paths: &[&str]) -> impl Fn(&Path) -> bool {
        let paths: BTreeSet<PathBuf> = paths.iter().map(PathBuf::from).collect();
        move |path: &Path| paths.contains(path)
    }

    #[test]
    fn validates_emulator_serial_and_uuid_formats() {
        assert!(is_emulator_serial("emulator-5554"));
        assert!(!is_emulator_serial("emulator-"));
        assert!(!is_emulator_serial("RFC12345"));

        assert!(is_uuid_format("12345678-1234-1234-1234-1234567890AB"));
        assert!(!is_uuid_format("not-a-uuid"));
    }

    #[test]
    fn uuid_format_needs_five_hex_groups_of_the_right_lengths() {
        assert!(is_uuid_format("0f9a2c4e-6b8d-4e1f-9a3c-5d7e9f1b3c5d"));
        assert!(!is_uuid_format("0F9A2C4E-6B8D-4E1F-9A3C"));
        assert!(!is_uuid_format("0F9A2C4E-6B8D-4E1F-9A3C-5D7E9F1B3C5D-1234"));
        assert!(!is_uuid_format("0F9A2C4E-6B8D-4E1F-9A3C-5D7E9F1B3C5"));
        assert!(!is_uuid_format("0F9A2C4G-6B8D-4E1F-9A3C-5D7E9F1B3C5D"));
    }

    #[test]
    fn default_android_sdk_needs_only_the_variable_its_host_uses() {
        assert_eq!(
            default_android_sdk(HostOs::Windows, only("LOCALAPPDATA", "C:/Users/dev/AppData/Local")),
            Some(PathBuf::from("C:/Users/dev/AppData/Local/Android/Sdk"))
        );
        assert_eq!(default_android_sdk(HostOs::Windows, only("HOME", "/home/dev")), None);
        assert_eq!(
            default_android_sdk(HostOs::MacOs, only("HOME", "/Users/dev")),
            Some(PathBuf::from("/Users/dev/Library/Android/sdk"))
        );
        assert_eq!(
            default_android_sdk(HostOs::Other, only("HOME", "/home/dev")),
            Some(PathBuf::from("/home/dev/Android/Sdk"))
        );
        assert_eq!(default_android_sdk(HostOs::Other, only("HOME", "")), None);
        assert_eq!(default_android_sdk(HostOs::MacOs, only("LOCALAPPDATA", "C:/")), None);
    }

    #[test]
    fn android_home_prefers_explicit_variables_over_the_default_sdk() {
        let all = |name: &str| match name {
            "ANDROID_HOME" => Some(OsString::from("/opt/android-home")),
            "ANDROID_SDK_ROOT" => Some(OsString::from("/opt/android-sdk-root")),
            "HOME" => Some(OsString::from("/Users/dev")),
            _ => None,
        };
        let nothing_exists = existing(&[]);
        assert_eq!(
            android_home(HostOs::MacOs, all, &nothing_exists),
            Some(PathBuf::from("/opt/android-home"))
        );

        let empty_home = |name: &str| match name {
            "ANDROID_HOME" => Some(OsString::new()),
            "ANDROID_SDK_ROOT" => Some(OsString::from("/opt/android-sdk-root")),
            _ => None,
        };
        assert_eq!(
            android_home(HostOs::MacOs, empty_home, &nothing_exists),
            Some(PathBuf::from("/opt/android-sdk-root"))
        );

        let empty_both = |name: &str| match name {
            "ANDROID_HOME" | "ANDROID_SDK_ROOT" => Some(OsString::new()),
            "HOME" => Some(OsString::from("/Users/dev")),
            _ => None,
        };
        assert_eq!(android_home(HostOs::MacOs, empty_both, &nothing_exists), None);
        assert_eq!(
            android_home(HostOs::MacOs, empty_both, existing(&["/Users/dev/Library/Android/sdk"])),
            Some(PathBuf::from("/Users/dev/Library/Android/sdk"))
        );
    }

    #[test]
    fn env_setting_reads_set_variables_and_skips_unset_ones() {
        assert_eq!(env_setting("CARGO_PKG_NAME"), Some("xtask".to_owned()));
        assert_eq!(env_setting("FIELDLOG_XTASK_TEST_VARIABLE_THAT_IS_NEVER_SET"), None);
    }

    #[test]
    fn installed_tool_returns_existing_files_and_names_missing_ones() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = manifest_dir.join("Cargo.toml");
        assert_eq!(
            installed_tool(manifest.clone(), "Cargo", "Install it.").unwrap(),
            manifest
        );

        let missing = manifest_dir.join("platform-tools/adb");
        assert_eq!(
            error_text(installed_tool(
                missing.clone(),
                "Android adb",
                "Install platform-tools."
            )),
            format!(
                "Android adb not found at {}. Install platform-tools.",
                missing.display()
            )
        );
        assert!(installed_tool(manifest_dir.to_path_buf(), "Android adb", "Install it.").is_err());
    }

    #[test]
    fn successful_stdout_returns_output_or_the_trimmed_error() {
        let success = output(true, "Fieldlog_UI_Tests\n", "");
        assert_eq!(successful_stdout(&success, "list AVDs").unwrap(), "Fieldlog_UI_Tests\n");
        assert_eq!(
            error_text(successful_stdout(&output(false, "", "  no emulator\n"), "list AVDs")),
            "Could not list AVDs: no emulator"
        );
    }

    #[test]
    fn avd_config_file_prefers_android_avd_home() {
        let both = |name: &str| match name {
            "ANDROID_AVD_HOME" => Some(OsString::from("/data/avd")),
            "HOME" => Some(OsString::from("/Users/dev")),
            _ => None,
        };
        assert_eq!(
            avd_config_file(both, "Fieldlog_UI_Tests"),
            Some(PathBuf::from("/data/avd/Fieldlog_UI_Tests.avd/config.ini"))
        );
        assert_eq!(
            avd_config_file(only("HOME", "/Users/dev"), "Fieldlog_UI_Tests"),
            Some(PathBuf::from(
                "/Users/dev/.android/avd/Fieldlog_UI_Tests.avd/config.ini"
            ))
        );
        assert_eq!(avd_config_file(only("PATH", "/usr/bin"), "Fieldlog_UI_Tests"), None);
    }

    #[test]
    fn avd_needs_creation_when_missing_or_narrow() {
        let listed = "Pixel_8_API_35\r\nFieldlog_UI_Tests\r\n";
        let wide = "avd.ini.encoding=UTF-8\nhw.lcd.height=2400\nhw.lcd.width=1080\n";
        let narrow = "avd.ini.encoding=UTF-8\nhw.lcd.height = 640\nhw.lcd.width = 320\n";
        assert!(!avd_needs_creation(listed, "Fieldlog_UI_Tests", Some(wide)));
        assert!(!avd_needs_creation(listed, "Fieldlog_UI_Tests", None));
        assert!(avd_needs_creation(listed, "Fieldlog_UI_Tests", Some(narrow)));
        assert!(avd_needs_creation("Pixel_8_API_35\n", "Fieldlog_UI_Tests", Some(wide)));
        assert!(avd_needs_creation("Fieldlog_UI_Tests_2\n", "Fieldlog_UI_Tests", None));
        assert!(!avd_needs_creation(
            listed,
            "Fieldlog_UI_Tests",
            Some("hw.lcd.height=320\n")
        ));
        assert!(!avd_needs_creation(
            listed,
            "Fieldlog_UI_Tests",
            Some("hw.lcd.width=3200\n")
        ));
    }

    #[test]
    fn android_abi_matches_the_host_architecture() {
        assert_eq!(android_abi("aarch64").unwrap(), "arm64-v8a");
        assert_eq!(android_abi("x86_64").unwrap(), "x86_64");
        assert_eq!(
            error_text(android_abi("riscv64")),
            "Unsupported host architecture 'riscv64' for the Android test emulator."
        );
    }

    #[test]
    fn missing_android_packages_lists_what_is_not_installed() {
        assert_eq!(missing_android_packages(true, true, "arm64-v8a"), Vec::<String>::new());
        assert_eq!(
            missing_android_packages(false, true, "arm64-v8a"),
            ["cmdline-tools/latest"]
        );
        assert_eq!(
            missing_android_packages(true, false, "x86_64"),
            ["system-images/android-35/google_apis/x86_64"]
        );
        assert_eq!(
            missing_android_packages(false, false, "arm64-v8a"),
            ["cmdline-tools/latest", "system-images/android-35/google_apis/arm64-v8a"]
        );
    }

    #[test]
    fn find_installed_android_image_picks_the_newest_supported_api() {
        let sdk = Path::new("/sdk");
        let installed = existing(&[
            "/sdk/system-images/android-26/google_apis/arm64-v8a/source.properties",
            "/sdk/system-images/android-34/google_apis/arm64-v8a/source.properties",
            "/sdk/system-images/android-36/google_apis/arm64-v8a/source.properties",
            "/sdk/system-images/android-35/google_apis/x86_64/source.properties",
        ]);
        assert_eq!(
            find_installed_android_image(sdk, "arm64-v8a", &installed),
            Some("system-images;android-34;google_apis;arm64-v8a".to_owned())
        );
        assert_eq!(
            find_installed_android_image(sdk, "x86_64", &installed),
            Some("system-images;android-35;google_apis;x86_64".to_owned())
        );
        assert_eq!(find_installed_android_image(sdk, "armeabi-v7a", &installed), None);
    }

    #[test]
    fn find_android_cli_prefers_the_sdk_tool() {
        let sdk = Path::new("/sdk");
        let cli = sdk_binary(Path::new("/sdk/cmdline-tools/latest/bin/android"));
        let cli_text = cli.to_string_lossy().into_owned();
        assert_eq!(find_android_cli(sdk, existing(&[cli_text.as_str()])), Some(cli));
    }

    #[test]
    fn sdk_tool_paths_follow_the_host_conventions() {
        let (exe, bat) = if cfg!(windows) { (".exe", ".bat") } else { ("", "") };
        assert_eq!(
            sdk_binary(Path::new("/sdk/platform-tools/adb")),
            PathBuf::from(format!("/sdk/platform-tools/adb{exe}"))
        );
        assert_eq!(
            avdmanager_path(Path::new("/sdk")),
            PathBuf::from(format!("/sdk/cmdline-tools/latest/bin/avdmanager{bat}"))
        );
    }

    #[test]
    fn emulator_serials_lists_running_and_starting_emulators() {
        let adb_devices = "List of devices attached\r\n\
                           emulator-5554\tdevice\r\n\
                           emulator-5556\toffline\r\n\
                           emulator-5558\tbootloader\r\n\
                           emulator-5560\tunauthorized\r\n\
                           RFC12345\tdevice\r\n\
                           emulator-5562\r\n\
                           \r\n";
        assert_eq!(
            emulator_serials(adb_devices),
            ["emulator-5554", "emulator-5556", "emulator-5558"]
        );
        assert_eq!(emulator_serials("List of devices attached\n\n"), Vec::<&str>::new());
    }

    #[test]
    fn matches_test_avd_by_prefix_or_exact_name() {
        assert!(matches_test_avd("Fieldlog_UI_Tests", None));
        assert!(matches_test_avd("Fieldlog_UI_Tests_API_34", None));
        assert!(!matches_test_avd("Pixel_8_API_35", None));
        assert!(matches_test_avd("Fieldlog_UI_Tests", Some("Fieldlog_UI_Tests")));
        assert!(!matches_test_avd("Fieldlog_UI_Tests_API_34", Some("Fieldlog_UI_Tests")));
    }

    #[test]
    fn avd_name_reads_the_first_line_of_successful_output() {
        assert_eq!(
            avd_name(&output(true, "Fieldlog_UI_Tests\r\nOK\r\n", "")),
            Some("Fieldlog_UI_Tests".to_owned())
        );
        assert_eq!(avd_name(&output(true, "  \r\nOK\r\n", "")), None);
        assert_eq!(avd_name(&output(true, "", "")), None);
        assert_eq!(
            avd_name(&output(false, "Fieldlog_UI_Tests\n", "error: device offline")),
            None
        );
    }

    #[test]
    fn android_emulator_checks_accept_only_a_booted_supported_test_emulator() {
        assert!(require_emulator_serial("emulator-5554").is_ok());
        assert_eq!(
            error_text(require_emulator_serial("RFC12345")),
            "Set FIELDLOG_ANDROID_TEST_SERIAL to a dedicated Fieldlog_UI_Tests emulator serial (got 'RFC12345')."
        );

        assert_eq!(
            require_test_avd_name("emulator-5554", Some("Fieldlog_UI_Tests".to_owned())).unwrap(),
            "Fieldlog_UI_Tests"
        );
        assert_eq!(
            error_text(require_test_avd_name("emulator-5554", None)),
            "Could not identify the selected Android emulator 'emulator-5554'."
        );
        assert!(require_test_avd_name("emulator-5554", Some("Pixel_8_API_35".to_owned())).is_err());

        assert!(is_boot_completed("1"));
        assert!(!is_boot_completed("0"));
        assert!(!is_boot_completed(""));
        assert!(require_booted("emulator-5554", "1").is_ok());
        assert_eq!(
            error_text(require_booted("emulator-5554", "")),
            "The selected Android test emulator 'emulator-5554' must be booted."
        );

        assert!(require_supported_api("emulator-5554", "26").is_ok());
        assert!(require_supported_api("emulator-5554", "35").is_ok());
        assert!(require_supported_api("emulator-5554", "25").is_err());
        assert!(require_supported_api("emulator-5554", "36").is_err());
        assert_eq!(
            error_text(require_supported_api("emulator-5554", "Baklava")),
            "Could not parse Android API level 'Baklava' from emulator 'emulator-5554'."
        );
    }

    #[test]
    fn best_ios_simulator_target_prefers_the_newest_numeric_available_runtime() {
        assert_eq!(
            best_ios_simulator_target(RUNTIMES_JSON).unwrap(),
            SimulatorTarget {
                runtime: "com.apple.CoreSimulator.SimRuntime.iOS-18-10".to_owned(),
                device_type: "com.apple.CoreSimulator.SimDeviceType.iPhone-16".to_owned(),
            }
        );
    }

    #[test]
    fn best_ios_simulator_target_falls_back_to_non_numeric_runtimes() {
        let beta_only = r#"{"runtimes": [
          {"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-26-0-beta", "version": "26.0", "isAvailable": true,
           "supportedDeviceTypes": [{"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17", "productFamily": "iPhone"}]}
        ]}"#;
        assert_eq!(
            best_ios_simulator_target(beta_only).unwrap().runtime,
            "com.apple.CoreSimulator.SimRuntime.iOS-26-0-beta"
        );
    }

    #[test]
    fn best_ios_simulator_target_needs_an_available_ios_runtime_with_an_iphone() {
        let unavailable = r#"{"runtimes": [
          {"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-18-2", "version": "18.2", "isAvailable": false},
          {"identifier": "com.apple.CoreSimulator.SimRuntime.watchOS-11-2", "version": "11.2", "isAvailable": true}
        ]}"#;
        assert_eq!(
            error_text(best_ios_simulator_target(unavailable)),
            "Install an iOS simulator runtime in Xcode Settings > Components, then rerun the tests."
        );

        let no_iphone = r#"{"runtimes": [
          {"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-18-2", "version": "18.2", "isAvailable": true,
           "supportedDeviceTypes": [{"identifier": "com.apple.CoreSimulator.SimDeviceType.iPad-mini-A17-Pro", "productFamily": "iPad"}]}
        ]}"#;
        assert_eq!(
            error_text(best_ios_simulator_target(no_iphone)),
            "The latest iOS simulator runtime has no supported iPhone device type."
        );
        assert!(best_ios_simulator_target("not json").is_err());
    }

    #[test]
    fn numeric_ios_runtime_needs_at_least_two_numeric_parts() {
        assert!(is_numeric_ios_runtime("com.apple.CoreSimulator.SimRuntime.iOS-18-2"));
        assert!(is_numeric_ios_runtime("com.apple.CoreSimulator.SimRuntime.iOS-18-2-1"));
        assert!(!is_numeric_ios_runtime("com.apple.CoreSimulator.SimRuntime.iOS-18"));
        assert!(!is_numeric_ios_runtime("com.apple.CoreSimulator.SimRuntime.iOS--2"));
        assert!(!is_numeric_ios_runtime("com.apple.CoreSimulator.SimRuntime.iOS-18-"));
        assert!(!is_numeric_ios_runtime("com.apple.CoreSimulator.SimRuntime.iOS-x8-2"));
        assert!(!is_numeric_ios_runtime("com.apple.CoreSimulator.SimRuntime.iOS-18-2b"));
        assert!(!is_numeric_ios_runtime("com.apple.CoreSimulator.SimRuntime.tvOS-18-2"));
    }

    #[test]
    fn existing_test_simulator_looks_only_in_the_selected_runtime() {
        assert_eq!(
            existing_test_simulator(DEVICES_JSON, "com.apple.CoreSimulator.SimRuntime.iOS-18-2").unwrap(),
            Some("0F9A2C4E-6B8D-4E1F-9A3C-5D7E9F1B3C5D".to_owned())
        );
        assert_eq!(
            existing_test_simulator(DEVICES_JSON, "com.apple.CoreSimulator.SimRuntime.iOS-18-10").unwrap(),
            None
        );
        assert!(existing_test_simulator("{}", "com.apple.CoreSimulator.SimRuntime.iOS-18-2").is_err());
    }

    #[test]
    fn created_simulator_udid_trims_and_requires_output() {
        assert_eq!(
            created_simulator_udid("0F9A2C4E-6B8D-4E1F-9A3C-5D7E9F1B3C5D\n").unwrap(),
            "0F9A2C4E-6B8D-4E1F-9A3C-5D7E9F1B3C5D"
        );
        assert_eq!(
            error_text(created_simulator_udid(" \n")),
            "xcrun simctl create returned an empty simulator UDID."
        );
    }

    #[test]
    fn require_simulator_udid_accepts_only_uuids() {
        assert!(require_simulator_udid("0F9A2C4E-6B8D-4E1F-9A3C-5D7E9F1B3C5D").is_ok());
        assert_eq!(
            error_text(require_simulator_udid("Fieldlog Tests")),
            "FIELDLOG_IOS_SIMULATOR_ID must be a simulator UDID. See docs/development.md#tests."
        );
    }

    #[test]
    fn require_dedicated_simulator_needs_one_matching_test_device() {
        let devices = output(true, DEVICES_JSON, "");
        assert!(require_dedicated_simulator(&devices, "0f9a2c4e-6b8d-4e1f-9a3c-5d7e9f1b3c5d").is_ok());
        assert!(require_dedicated_simulator(&devices, "11111111-2222-3333-4444-555555555555").is_ok());
        assert_eq!(
            error_text(require_dedicated_simulator(
                &devices,
                "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE"
            )),
            "The selected simulator must be an available dedicated Fieldlog Tests device."
        );
        assert!(require_dedicated_simulator(&devices, "99999999-2222-3333-4444-555555555555").is_err());

        let duplicated = output(
            true,
            r#"{"devices": {
              "com.apple.CoreSimulator.SimRuntime.iOS-17-5": [{"udid": "11111111-2222-3333-4444-555555555555", "name": "Fieldlog Tests"}],
              "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [{"udid": "11111111-2222-3333-4444-555555555555", "name": "Fieldlog Tests"}]
            }}"#,
            "",
        );
        assert!(require_dedicated_simulator(&duplicated, "11111111-2222-3333-4444-555555555555").is_err());

        assert_eq!(
            error_text(require_dedicated_simulator(
                &output(false, DEVICES_JSON, "simctl failed"),
                "0F9A2C4E-6B8D-4E1F-9A3C-5D7E9F1B3C5D"
            )),
            "Could not list available iOS simulators."
        );
    }

    #[test]
    fn simulator_app_prefers_device_hub() {
        let developer_dir = output(true, "/Applications/Xcode.app/Contents/Developer\n", "");
        let both = existing(&[
            "/Applications/Xcode.app/Contents/Developer/../Applications/DeviceHub.app",
            "/Applications/Xcode.app/Contents/Developer/Applications/Simulator.app",
        ]);
        assert_eq!(
            simulator_app(&developer_dir, both).unwrap(),
            PathBuf::from("/Applications/Xcode.app/Contents/Developer/../Applications/DeviceHub.app")
        );

        let simulator_only = existing(&["/Applications/Xcode.app/Contents/Developer/Applications/Simulator.app"]);
        assert_eq!(
            simulator_app(&developer_dir, simulator_only).unwrap(),
            PathBuf::from("/Applications/Xcode.app/Contents/Developer/Applications/Simulator.app")
        );

        assert_eq!(
            error_text(simulator_app(&developer_dir, existing(&[]))),
            "The selected Xcode has no simulator UI application."
        );
        assert_eq!(
            error_text(simulator_app(&output(false, "", "xcode-select: error"), existing(&[]))),
            "Could not locate Xcode developer directory."
        );
    }
}
