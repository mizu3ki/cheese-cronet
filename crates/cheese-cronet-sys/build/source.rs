use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use super::{CHROMIUM, LINK_INFO, LinkInfo, REVISION, Result, Target};

const APPLE_MOBILE_DEPLOYMENT_TARGET: &str = "15.0";

// Keep the source build configuration aligned with SagerNet's cronet-go builder.
// Copyright (C) 2022 by nekohasekai <contact-sagernet@sekai.icu>
// SPDX-License-Identifier: GPL-3.0-or-later
const FLAGS: &str = r#"
is_official_build=true is_debug=false is_component_build=false is_clang=true
is_cronet_build=true use_clang_modules=false use_thin_lto=false chrome_pgo_phase=0
fatal_linker_warnings=false treat_warnings_as_errors=false use_udev=false use_aura=false
use_ozone=false use_gio=false use_glib=false use_kerberos=false disable_zstd_filter=false
enable_reporting=false enable_bracketed_proxy_uris=true enable_quic_proxy_support=true
use_nss_certs=false enable_backup_ref_ptr_support=false enable_dangling_raw_ptr_checks=false
exclude_unwind_tables=true enable_resource_allowlist_generation=false
symbol_level=0 enable_dsyms=false optimize_for_size=true
"#;

pub(super) fn target(cargo_target: String) -> Result<(String, bool)> {
    println!("cargo:rerun-if-env-changed=CHEESE_CRONET_EXPORT_DIR");
    println!("cargo:rerun-if-env-changed=CHEESE_CRONET_BUILD_TARGET");
    let exporting = env::var_os("CHEESE_CRONET_EXPORT_DIR").is_some();
    match env::var("CHEESE_CRONET_BUILD_TARGET") {
        Ok(target) if exporting => Ok((target, true)),
        Ok(_) => Err("CHEESE_CRONET_BUILD_TARGET requires CHEESE_CRONET_EXPORT_DIR".into()),
        Err(_) => Ok((cargo_target, exporting)),
    }
}

pub(super) fn bundle(
    triple: &str,
    target: &Target,
    checkout: &Path,
    out: &Path,
) -> Result<PathBuf> {
    println!("cargo:rerun-if-changed=native");
    let src = checkout.join("src");
    if !src.join("get-clang.sh").is_file() {
        return Err(format!(
            "missing {}. Run git submodule update --init --checkout third_party/naiveproxy, or enable download-binaries.",
            src.join("get-clang.sh").display()
        ).into());
    }
    // Keep a regular Windows path for Git Bash and the native GN tools.
    let src = std::path::absolute(src)?;
    println!(
        "cargo:rerun-if-changed={}",
        checkout.join("CHROMIUM_VERSION").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        src.join("components/cronet/BUILD.gn").display()
    );
    if fs::read_to_string(checkout.join("CHROMIUM_VERSION"))?.trim() != CHROMIUM {
        return Err(format!("NaiveProxy submodule must use Chromium {CHROMIUM}").into());
    }
    let revision = Command::new("git")
        .current_dir(checkout)
        .args(["rev-parse", "HEAD"])
        .output()?;
    if !revision.status.success() || String::from_utf8_lossy(&revision.stdout).trim() != REVISION {
        return Err(format!("NaiveProxy submodule must be checked out at {REVISION}").into());
    }
    let cargo_work = out.join("cronet").join(triple);
    let work = if target.os == "win" {
        // Ninja's MSVC dependency scanner still uses GetFullPathNameA.
        src.join("out").join(format!("cheese-{}", target.cpu))
    } else {
        cargo_work.clone()
    };
    let lock_path = src.join("out/.cheese-cronet-toolchain.lock");
    fs::create_dir_all(lock_path.parent().unwrap())?;
    let lock = fs::File::create(lock_path)?;
    lock.lock()?;

    prepare(&src, &work, target)?;
    let export = env::var_os("CHEESE_CRONET_EXPORT_DIR");
    let apple_mobile = target.apple_platform.is_some();
    println!("cargo:rerun-if-env-changed=CHEESE_CRONET_SCCACHE");
    let sccache = matches!(env::var("CHEESE_CRONET_SCCACHE").as_deref(), Ok("1"));
    let patch = if apple_mobile {
        Some("build/apple-message-pump.patch")
    } else if sccache && target.os == "win" && target.cpu == "arm64" {
        // sccache's clang-cl parser needs a separate -o argument for assembly.
        Some("build/windows-arm64-asm-output.patch")
    } else {
        None
    };
    let build = || {
        compile(
            &src,
            &work,
            target,
            export.is_some() && !apple_mobile,
            sccache,
        )
    };
    // Downstream ELF linkers must be able to read the exported objects.
    if matches!(target.os.as_str(), "linux" | "openwrt" | "android") {
        with_source_patch(checkout, "build/no-crel.patch", build)?;
    } else if let Some(patch) = patch {
        with_source_patch(checkout, patch, build)?;
    } else {
        build()?;
    }
    let native_dir = work.join("obj/components/cronet");
    let dir = cargo_work.join("obj/components/cronet");
    let link = parse_link_info(triple, &native_dir)?;
    if export.is_some() && apple_mobile {
        link_apple_sample(
            &src,
            &work,
            target,
            &native_dir.join(target.archive_name()),
            &link,
        )?;
    }
    if native_dir != dir {
        fs::create_dir_all(&dir)?;
        for name in [target.archive_name(), target.quic_archive()] {
            fs::copy(native_dir.join(name), dir.join(name))?;
        }
    }
    fs::write(dir.join(LINK_INFO), serde_json::to_vec_pretty(&link)?)?;
    if let Some(export) = export {
        let export = PathBuf::from(export);
        fs::create_dir_all(&export)?;
        for name in [target.archive_name(), target.quic_archive(), LINK_INFO] {
            fs::copy(dir.join(name), export.join(name))?;
        }
    }
    Ok(dir)
}

fn prepare(src: &Path, out: &Path, target: &Target) -> Result<()> {
    println!("cargo:rerun-if-env-changed=CHEESE_CRONET_BASH");
    let bash = bash()?;
    let host = env::var("HOST")?;
    if host == "x86_64-unknown-linux-gnu" && !(target.os == "linux" && target.cpu == "x64") {
        get_clang(&bash, src, "linux", "x64", None)?;
        #[cfg(unix)]
        {
            let link = src.join("build/linux/debian_bullseye_amd64-sysroot");
            if !fs::exists(&link)? {
                std::os::unix::fs::symlink(
                    src.join("out/sysroot-build/bullseye/bullseye_amd64_staging"),
                    link,
                )?;
            }
        }
    }
    let openwrt = target.openwrt.as_ref().map(|sdk| {
        sdk.iter()
            .map(|(k, v)| format!(r#"{k}="{v}""#))
            .collect::<Vec<_>>()
            .join(" ")
    });
    get_clang(
        &bash,
        src,
        &target.os,
        &target.cpu,
        openwrt.as_deref().map(|flags| (flags, out)),
    )
}

fn bash() -> Result<PathBuf> {
    if let Some(path) = env::var_os("CHEESE_CRONET_BASH") {
        let path = PathBuf::from(path);
        if !path.is_absolute() || !path.is_file() {
            return Err("CHEESE_CRONET_BASH must be the absolute path to a Bash executable".into());
        }
        return Ok(path);
    }
    if !cfg!(windows) {
        return Ok(PathBuf::from("bash"));
    }

    // Windows searches System32 ahead of the inherited PATH for a bare command
    // name. Locate the Bash wrapper belonging to the active Git installation.
    let output = Command::new("git").arg("--exec-path").output()?;
    if output.status.success() {
        let exec_path = String::from_utf8(output.stdout)?;
        let exec_path = Path::new(exec_path.trim());
        if exec_path.is_absolute() {
            for dir in exec_path.ancestors() {
                let wrapper = dir.join("bin/bash.exe");
                if wrapper.is_file() && dir.join("usr/bin/bash.exe").is_file() {
                    return Ok(wrapper);
                }
            }
        }
    }
    Err("Git for Windows Bash was not found. Install Git for Windows or set CHEESE_CRONET_BASH to its bin\\bash.exe.".into())
}

fn get_clang(
    bash: &Path,
    src: &Path,
    os: &str,
    cpu: &str,
    openwrt: Option<(&str, &Path)>,
) -> Result<()> {
    let mut command = Command::new(bash);
    command
        .current_dir(src)
        .arg("./get-clang.sh")
        .env(
            "EXTRA_FLAGS",
            format!(r#"target_os="{os}" target_cpu="{cpu}""#),
        )
        .env_remove("OPENWRT_FLAGS");
    if let Some((flags, out)) = openwrt {
        command.env("OPENWRT_FLAGS", flags);
        configure_openwrt_download(&mut command, out)?;
    }
    run(&mut command)
}

#[cfg(unix)]
fn configure_openwrt_download(command: &mut Command, out: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let path = env::var_os("PATH").ok_or("PATH is required to locate curl")?;
    let curl = env::split_paths(&path)
        .map(|dir| dir.join("curl"))
        .find(|curl| curl.is_file())
        .ok_or("curl is required to download the OpenWrt toolchain")?;

    let tools = out.join("openwrt-tools");
    fs::create_dir_all(&tools)?;
    let wrapper = tools.join("curl");
    fs::write(&wrapper, include_bytes!("openwrt-curl.sh"))?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;
    let path = env::join_paths(std::iter::once(tools).chain(env::split_paths(&path)))?;
    command
        .env("CHEESE_CRONET_REAL_CURL", std::path::absolute(curl)?)
        .env("PATH", path);
    Ok(())
}

#[cfg(not(unix))]
fn configure_openwrt_download(_command: &mut Command, _out: &Path) -> Result<()> {
    Ok(())
}

fn with_source_patch(
    checkout: &Path,
    patch: &str,
    build: impl FnOnce() -> Result<()>,
) -> Result<()> {
    println!("cargo:rerun-if-changed={patch}");
    let patch = Path::new(env!("CARGO_MANIFEST_DIR")).join(patch);
    let git_apply = |options: &[&str]| {
        let mut git = Command::new("git");
        git.current_dir(checkout)
            .arg("apply")
            .args(options)
            .arg("--")
            .arg(&patch);
        git
    };

    // The toolchain lock also covers the temporary patch. Respect a checkout
    // that already contains the fix.
    if git_apply(&["--reverse", "--check"])
        .stderr(Stdio::null())
        .status()?
        .success()
    {
        return build();
    }

    run(&mut git_apply(&[]))?;
    let result = build();
    run(&mut git_apply(&["--reverse"]))?;
    result
}

fn compile(
    src: &Path,
    out: &Path,
    target: &Target,
    link_upstream_sample: bool,
    sccache: bool,
) -> Result<()> {
    let gn = src.join(if cfg!(windows) {
        "gn/out/gn.exe"
    } else {
        "gn/out/gn"
    });
    let mut args = gn_args(target);
    if sccache {
        args.push_str(r#" cc_wrapper="sccache""#);
    }
    run(Command::new(gn)
        .current_dir(src)
        .env("DEPOT_TOOLS_WIN_TOOLCHAIN", "0")
        .arg("gen")
        .arg(out)
        .arg(format!("--args={args}")))?;
    let jobs = env::var("NUM_JOBS").unwrap_or_else(|_| "1".into());
    let mut ninja = Command::new("ninja");
    ninja
        .arg("-C")
        .arg(out)
        .args(["-j", &jobs, "cronet_static"]);
    if link_upstream_sample {
        ninja.arg("cronet_sample");
    }
    run(&mut ninja)?;
    let python = if cfg!(windows) { "python" } else { "python3" };
    run(Command::new(python)
        .arg("native/build.py")
        .arg(src)
        .arg(out)
        .arg(out.join("obj/components/cronet"))
        .arg(&target.os))
}

fn gn_args(target: &Target) -> String {
    let mut args = format!(
        r#"{FLAGS} target_os="{}" target_cpu="{}""#,
        target.os, target.cpu
    );
    match &target.sysroot {
        Some(sysroot) => args.push_str(&format!(
            r#" use_sysroot=true target_sysroot="//{sysroot}""#
        )),
        None => args.push_str(" use_sysroot=false"),
    }
    match target.os.as_str() {
        "linux" | "openwrt" if target.cpu == "x64" => {
            args.push_str(" use_cfi_icall=false is_cfi=false")
        }
        "mac" => args.push_str(" mac_allow_system_xcode_for_official_builds_for_testing=true"),
        "android" => args.push_str(" default_min_sdk_version=23"),
        _ => {}
    }
    if target.os == "openwrt" {
        args.push_str(" build_static=true use_allocator_shim=false use_partition_alloc=false");
    }
    if let (Some(platform), Some(environment)) = (&target.apple_platform, &target.apple_environment)
    {
        args.push_str(&format!(
            r#" target_platform="{platform}" target_environment="{environment}" ios_deployment_target="{APPLE_MOBILE_DEPLOYMENT_TARGET}" ios_enable_code_signing=false enable_built_in_dns=true ios_partition_alloc_enabled=false"#
        ));
    }
    args.push(' ');
    args.push_str(&target.flags.join(" "));
    args
}

fn link_apple_sample(
    src: &Path,
    out: &Path,
    target: &Target,
    archive: &Path,
    link: &LinkInfo,
) -> Result<()> {
    let (sdk, os, environment) = match (
        target.apple_platform.as_deref(),
        target.apple_environment.as_deref(),
    ) {
        (Some("iphoneos"), Some("device")) => ("iphoneos", "ios", ""),
        (Some("iphoneos"), Some("simulator")) => ("iphonesimulator", "ios", "-simulator"),
        (Some("tvos"), Some("device")) => ("appletvos", "tvos", ""),
        (Some("tvos"), Some("simulator")) => ("appletvsimulator", "tvos", "-simulator"),
        _ => return Err("unsupported Apple mobile SDK".into()),
    };
    let arch = if target.cpu == "x64" {
        "x86_64"
    } else {
        &target.cpu
    };
    let clang_target = format!("{arch}-apple-{os}{APPLE_MOBILE_DEPLOYMENT_TARGET}{environment}");
    let native = src.join("components/cronet/native");
    let sample = "build/apple-smoke.c";
    println!("cargo:rerun-if-changed={sample}");

    // The GN sample also links libbase.a, whose Objective-C objects are already
    // in the complete Cronet archive. Link the same inputs consumers receive.
    let mut clang = Command::new("xcrun");
    clang
        .args(["--sdk", sdk, "clang", "-target", &clang_target, "-Wl,-ObjC"])
        .arg("-I")
        .arg(native.join("include"))
        .arg("-I")
        .arg(native.join("generated"))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join(sample))
        .arg(archive.with_file_name(target.quic_archive()))
        .arg(archive)
        .arg("-o")
        .arg(out.join("cheese_cronet_sample"));
    for library in &link.libraries {
        clang.arg(format!("-l{library}"));
    }
    for framework in &link.frameworks {
        clang.args(["-framework", framework]);
    }
    run(&mut clang)
}

fn parse_link_info(triple: &str, dir: &Path) -> Result<LinkInfo> {
    let sample = fs::read_to_string(dir.join("cronet_sample.ninja"))?;
    let mut info = LinkInfo {
        target: triple.to_owned(),
        source_revision: REVISION.to_owned(),
        chromium_version: CHROMIUM.to_owned(),
        quic_abi: 1,
        libraries: Vec::new(),
        frameworks: Vec::new(),
    };
    for line in sample.lines().map(str::trim) {
        if let Some(libs) = line.strip_prefix("libs = ") {
            for lib in libs.split_whitespace() {
                let library = lib.strip_prefix("-l").or_else(|| lib.strip_suffix(".lib"));
                if let Some(library) = library {
                    info.libraries.push(library.to_owned());
                }
            }
        }
        if let Some(frameworks) = line.strip_prefix("frameworks = ") {
            let mut words = frameworks.split_whitespace();
            while let Some(word) = words.next() {
                if word == "-framework" {
                    info.frameworks.push(
                        words
                            .next()
                            .ok_or("missing framework in cronet_sample.ninja")?
                            .to_owned(),
                    );
                }
            }
        }
    }
    Ok(info)
}

fn run(command: &mut Command) -> Result<()> {
    let status = command
        .status()
        .map_err(|error| format!("could not run {command:?}: {error}"))?;
    if !status.success() {
        return Err(format!("{command:?} exited with {status}").into());
    }
    Ok(())
}
