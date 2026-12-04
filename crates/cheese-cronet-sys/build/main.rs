use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[cfg(feature = "download-binaries")]
mod download;
#[cfg(not(feature = "download-binaries"))]
mod source;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const REVISION: &str = "467414d80e1158e1a98dbd8b5b315ea860ec30f8";
const CHROMIUM: &str = "154.0.8037.49";
const LINK_INFO: &str = "link-info.json";

#[derive(Deserialize)]
#[cfg_attr(feature = "download-binaries", allow(dead_code))]
struct Target {
    os: String,
    cpu: String,
    sysroot: Option<String>,
    openwrt: Option<BTreeMap<String, String>>,
    apple_platform: Option<String>,
    apple_environment: Option<String>,
    #[serde(default)]
    flags: Vec<String>,
}

impl Target {
    fn archive_name(&self) -> &'static str {
        if self.os == "win" {
            "cronet_static.lib"
        } else {
            "libcronet_static.a"
        }
    }
}

#[derive(Deserialize, Serialize)]
struct LinkInfo {
    target: String,
    source_revision: String,
    chromium_version: String,
    libraries: Vec<String>,
    frameworks: Vec<String>,
}

impl LinkInfo {
    fn read(dir: &Path, triple: &str, target: &Target) -> Result<Self> {
        let info: Self = serde_json::from_slice(&fs::read(dir.join(LINK_INFO))?)?;
        if info.target != triple
            || info.source_revision != REVISION
            || info.chromium_version != CHROMIUM
        {
            return Err(format!(
                "Cronet bundle at {} does not match {CHROMIUM} ({REVISION}) for {triple}",
                dir.display()
            )
            .into());
        }
        if !dir.join(target.archive_name()).is_file() {
            return Err(format!(
                "Cronet bundle is missing {}",
                dir.join(target.archive_name()).display()
            )
            .into());
        }
        Ok(info)
    }

    fn emit(&self, archive_dir: &Path) -> Result<()> {
        for name in self.libraries.iter().chain(&self.frameworks) {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.+-".contains(&c))
            {
                return Err(format!("invalid native link name {name:?}").into());
            }
        }
        println!("cargo:rustc-link-search=native={}", archive_dir.display());
        println!("cargo:rustc-link-lib=static=cronet_static");
        for name in &self.libraries {
            println!("cargo:rustc-link-lib={name}");
        }
        for name in &self.frameworks {
            println!("cargo:rustc-link-lib=framework={name}");
        }
        Ok(())
    }
}

fn main() {
    if let Err(error) = build() {
        panic!("Cronet build failed: {error}");
    }
}

fn build() -> Result<()> {
    println!("cargo:rerun-if-env-changed=DOCS_RS");
    if env::var_os("DOCS_RS").is_some() {
        return Ok(());
    }

    println!("cargo:rerun-if-changed=targets.json");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let triple = env::var("TARGET")?;
    #[cfg(not(feature = "download-binaries"))]
    let (triple, exporting) = source::target(triple)?;
    let targets: BTreeMap<String, Target> = serde_json::from_str(include_str!("../targets.json"))?;
    let target = targets
        .get(&triple)
        .ok_or_else(|| format!("unsupported Cronet target {triple}"))?;

    #[cfg(not(feature = "download-binaries"))]
    let dir = {
        let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
        source::bundle(
            &triple,
            target,
            &manifest.join("../../third_party/naiveproxy"),
            &out,
        )?
    };
    #[cfg(not(feature = "download-binaries"))]
    if exporting {
        return Ok(());
    }
    #[cfg(feature = "download-binaries")]
    let dir = download::bundle(&triple, target, &out)?;

    if target.os == "win"
        && !env::var("CARGO_CFG_TARGET_FEATURE")?
            .split(',')
            .any(|flag| flag == "crt-static")
    {
        return Err("Windows Cronet uses the static MSVC CRT. Build the application with -C target-feature=+crt-static.".into());
    }
    LinkInfo::read(&dir, &triple, target)?.emit(&dir)?;
    if target.os == "win" {
        println!("cargo:rustc-link-lib=static:-bundle=libcpmt");
    }
    Ok(())
}
