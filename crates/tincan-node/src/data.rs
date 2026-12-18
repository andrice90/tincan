//! The node's data folder: `identity.key`, `node.token`, `tincan.db`, `blobs/`, plus the
//! `pairing-code.txt` and `status.json` it writes for its admin.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use tincan_core::keys::{Identity, random_bytes};
use tincan_core::node::NODE_TOKEN_LEN;

/// Secret key file (32 bytes), the same layout as a desktop profile.
pub const KEY_FILE: &str = "identity.key";
/// Pairing token file (16 bytes).
pub const TOKEN_FILE: &str = "node.token";
/// SQLite database.
pub const DB_FILE: &str = "tincan.db";
/// Blob store folder.
pub const BLOBS_DIR: &str = "blobs";
/// Lock file (one running node per folder).
pub const LOCK_FILE: &str = "tincan-node.lock";
/// The current pairing code, written at start.
pub const PAIRING_FILE: &str = "pairing-code.txt";
/// What the node is doing, rewritten every 30 s (read by `tincan-node health`).
pub const STATUS_FILE: &str = "status.json";

/// The held lock on the data folder.
#[derive(Debug)]
pub struct DataLock {
    _file: File,
}

/// Create the folder and lock it.
pub fn lock(dir: &Path) -> Result<DataLock> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating the data folder {}", dir.display()))?;
    let path = dir.join(LOCK_FILE);
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(DataLock { _file: file }),
        Err(std::fs::TryLockError::WouldBlock) => bail!("another tincan-node is already running with the data folder {}", dir.display()),
        Err(std::fs::TryLockError::Error(e)) => Err(e).with_context(|| format!("locking {}", path.display())),
    }
}

/// Write `bytes` to `path` atomically (temp file, fsync, rename), readable by the owner only
/// on Unix.
fn write_secret(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn read_exact<const N: usize>(path: &Path) -> Result<Option<[u8; N]>> {
    match File::open(path) {
        Ok(mut f) => {
            let mut buf = Vec::with_capacity(N + 1);
            f.read_to_end(&mut buf)?;
            let arr: [u8; N] = buf.as_slice().try_into().map_err(|_| anyhow::anyhow!("{} is damaged (expected {N} bytes)", path.display()))?;
            Ok(Some(arr))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The node's identity, made on first start.
pub fn identity(dir: &Path) -> Result<Identity> {
    let path = dir.join(KEY_FILE);
    if let Some(b) = read_exact::<32>(&path)? {
        return Ok(Identity::from_bytes(&b));
    }
    let id = Identity::generate();
    write_secret(&path, &id.to_bytes())?;
    Ok(id)
}

/// The pairing token, made on first start.
pub fn token(dir: &Path) -> Result<[u8; NODE_TOKEN_LEN]> {
    let path = dir.join(TOKEN_FILE);
    if let Some(t) = read_exact::<NODE_TOKEN_LEN>(&path)? {
        return Ok(t);
    }
    rotate_token(dir)
}

/// Replace the pairing token: old pairing codes stop working. Servers already paired keep
/// their node (pairing only gates new servers).
pub fn rotate_token(dir: &Path) -> Result<[u8; NODE_TOKEN_LEN]> {
    std::fs::create_dir_all(dir)?;
    let t: [u8; NODE_TOKEN_LEN] = random_bytes();
    write_secret(&dir.join(TOKEN_FILE), &t)?;
    Ok(t)
}

/// Path of a file in the data folder.
pub fn path(dir: &Path, name: &str) -> PathBuf { dir.join(name) }

/// Write a file the admin reads (pairing code, status), atomically. The pairing code holds
/// the token, so it is owner-readable only, like the token.
pub fn write_text(dir: &Path, name: &str, text: &str) -> Result<()> { write_secret(&dir.join(name), text.as_bytes()) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_and_token_persist() {
        let dir = tempfile::tempdir().unwrap();
        let a = identity(dir.path()).unwrap();
        let b = identity(dir.path()).unwrap();
        assert_eq!(a.user(), b.user());
        let t1 = token(dir.path()).unwrap();
        assert_eq!(token(dir.path()).unwrap(), t1);
        let t2 = rotate_token(dir.path()).unwrap();
        assert_ne!(t1, t2);
        assert_eq!(token(dir.path()).unwrap(), t2);
    }

    #[test]
    fn one_node_per_folder() {
        let dir = tempfile::tempdir().unwrap();
        let _l = lock(dir.path()).unwrap();
        assert!(lock(dir.path()).is_err());
    }

    #[test]
    fn damaged_key_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(KEY_FILE), b"short").unwrap();
        assert!(identity(dir.path()).is_err());
    }
}
