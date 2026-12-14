use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use super::{LINK_INFO, LinkInfo, Result, Target};

fn release() -> &'static str {
    include_str!("../release-tag.txt").trim()
}
const RELEASES: &str = "https://github.com/mizu3ki/cheese-cronet/releases/download";

pub(super) fn bundle(triple: &str, target: &Target, out: &Path) -> Result<PathBuf> {
    println!("cargo:rerun-if-env-changed=CHEESE_CRONET_LIB_DIR");
    println!("cargo:rerun-if-env-changed=CHEESE_CRONET_CACHE_DIR");
    println!("cargo:rerun-if-changed=release-tag.txt");
    if let Some(dir) = env::var_os("CHEESE_CRONET_LIB_DIR") {
        let dir = PathBuf::from(dir).canonicalize()?;
        return Ok(dir);
    }
    // An ABI 1 development bundle must never overwrite a legacy Cronet cache.
    let mut root = cache_root(out)?.join(release());
    if cfg!(feature = "chromium-net") {
        root.push("quic-abi-1");
    }
    let dir = root.join(triple);
    if LinkInfo::read(&dir, triple, target).is_ok() {
        return Ok(dir);
    }
    fs::create_dir_all(&root)?;
    let lock = File::create(root.join(format!(".{triple}.lock")))?;
    lock.lock()?;
    if LinkInfo::read(&dir, triple, target).is_err() {
        if cfg!(feature = "chromium-net") && release() == "v154.0.8037.49-3" {
            return Err("Cronet -3 predates Chromium net ABI 1. Build from source or set CHEESE_CRONET_LIB_DIR to a matching ABI 1 bundle.".into());
        }
        fetch(&dir, triple, target)?;
    }
    Ok(dir)
}

fn cache_root(out: &Path) -> Result<PathBuf> {
    if let Some(dir) = env::var_os("CHEESE_CRONET_CACHE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let cargo_home = env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        env::var_os(home).map(|path| PathBuf::from(path).join(".cargo"))
    });
    Ok(cargo_home
        .as_deref()
        .and_then(|dir| dir.canonicalize().ok())
        .as_deref()
        .unwrap_or(out)
        .join("cheese-cronet"))
}

fn fetch(dir: &Path, triple: &str, target: &Target) -> Result<()> {
    let release = release();
    let asset = format!("cheese-cronet-{triple}.tar.gz");
    let base = format!("{RELEASES}/{release}");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(180)))
        .build()
        .into();
    let mut hashes = agent
        .get(format!("{base}/SHA256SUMS"))
        .call()
        .map_err(|error| format!("could not read {release} checksums: {error}"))?;
    let hashes = hashes.body_mut().read_to_string()?;
    let expected = hashes
        .lines()
        .find_map(|line| {
            let (hash, name) = line.split_once(char::is_whitespace)?;
            (name.trim().trim_start_matches('*') == asset).then_some(hash)
        })
        .ok_or_else(|| format!("{asset} is absent from {release} SHA256SUMS"))?;
    let staging = dir.with_extension("part");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir(&staging)?;
    let archive = staging.join(&asset);
    let result = (|| {
        let mut response = agent.get(format!("{base}/{asset}")).call()?;
        let mut reader = response.body_mut().as_reader();
        let mut file = File::create(&archive)?;
        let mut hash = Sha256::new();
        io::copy(
            &mut reader,
            &mut HashWriter {
                file: &mut file,
                hash: &mut hash,
            },
        )?;
        drop(file);
        if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected) {
            return Err(format!("SHA-256 mismatch for {asset}").into());
        }
        unpack(&archive, &staging, target)?;
        fs::remove_file(&archive)?;
        LinkInfo::read(&staging, triple, target)?;
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        fs::rename(&staging, dir)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn unpack(archive: &Path, dir: &Path, target: &Target) -> Result<()> {
    let mut tar = tar::Archive::new(GzDecoder::new(File::open(archive)?));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        let Some(name) = path.file_name() else {
            continue;
        };
        if matches!(name.to_str(), Some(LINK_INFO))
            || name == target.archive_name()
            || name == target.quic_archive()
        {
            if !entry.header().entry_type().is_file() {
                return Err(format!("unexpected type in Cronet archive for {name:?}").into());
            }
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .open(dir.join(name))?;
            io::copy(&mut entry, &mut file)?;
        }
    }
    Ok(())
}

struct HashWriter<'a> {
    file: &'a mut File,
    hash: &'a mut Sha256,
}

impl Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.file.write(bytes)?;
        self.hash.update(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
