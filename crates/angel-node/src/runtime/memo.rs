use super::*;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use sha2::{Digest, Sha256};
use std::{io::Read, os::unix::fs::MetadataExt, path::Component};

pub(super) fn read(node: &Node, id: RunId) -> Result<Memo> {
    preview(node, id, true)
}

pub(super) fn preview(node: &Node, id: RunId, remote: bool) -> Result<Memo> {
    let spec = Record::load(id)?.spec;
    ensure!(
        spec.id == id && spec.session.compute_node_id == node.id && spec.agent_node_id == node.id,
        "wrong run"
    );
    let text = read_file(
        if remote {
            &node.c.memo_roots
        } else {
            std::slice::from_ref(&spec.session.session_dir)
        },
        &spec.session.session_dir,
        &spec.memo_path,
    )?;
    let changed = format!("{:x}", Sha256::digest(text.as_bytes())) != spec.memo_sha256;
    Ok(Memo { text, changed })
}

fn read_file(roots: &[PathBuf], session: &Path, path: &Path) -> Result<String> {
    let root = roots
        .iter()
        .find(|r| r.is_absolute() && r.parent().is_some() && session.starts_with(r))
        .context("outside workspace")?;
    let relative = path.strip_prefix(session)?;
    ensure!(
        path.components()
            .all(|c| !matches!(c, Component::ParentDir)),
        "parent traversal"
    );
    let dir = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let workspace = openat2(CWD, root, dir, Mode::empty(), ResolveFlags::NO_SYMLINKS)?;
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
    let sub = session.strip_prefix(root)?;
    let base = openat2(
        &workspace,
        if sub.as_os_str().is_empty() {
            Path::new(".")
        } else {
            sub
        },
        dir,
        Mode::empty(),
        resolve,
    )?;
    // Validate the pinned inode before opening it for I/O (including FIFOs and devices).
    let fd = openat2(
        &base,
        relative,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        resolve,
    )?;
    let pinned = fs::File::from(fd);
    let meta = pinned.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.len() <= MAX_MEMO_BYTES as u64,
        "invalid memo"
    );
    use std::os::fd::AsRawFd;
    let file = fs::File::open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))?;
    let mut text = String::new();
    file.take(MAX_MEMO_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() <= MAX_MEMO_BYTES, "memo too large");
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn restrict_read_to_registered_session() -> Result<()> {
        let root = env::temp_dir().join(RunId::random().to_string());
        let session = root.join("project");
        fs::create_dir_all(&session)?;
        let path = session.join("memo.md");
        let roots = std::slice::from_ref(&root);
        let read = |p: &Path| read_file(roots, &session, p);
        fs::write(&path, "hello")?;
        assert_eq!(read(&path)?, "hello");
        assert!(read_file(&[], &session, &path).is_err());
        assert_eq!(
            read_file(std::slice::from_ref(&session), &session, &path)?,
            "hello"
        );
        fs::write(root.join("other"), "outside")?;
        assert!(read(&session.join("../other")).is_err());
        assert!(read(&root.join("other")).is_err());
        fs::write(&path, vec![0; MAX_MEMO_BYTES + 1])?;
        assert!(read(&path).is_err());
        fs::remove_file(&path)?;
        symlink(root.join("other"), &path)?;
        assert!(read(&path).is_err());
        fs::remove_file(&path)?;
        fs::hard_link(root.join("other"), &path)?;
        assert!(read(&path).is_err());
        fs::remove_file(&path)?;
        fs::remove_dir(&session)?;
        symlink(&root, &session)?;
        assert!(read(&session.join("other")).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
