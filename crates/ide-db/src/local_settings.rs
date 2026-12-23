use ide_core::IdeResult;
use std::path::Path;

pub(super) fn persist_local(path: &Path, data: &[u8]) -> IdeResult<()> {
    let dir = path.parent().expect("registry paths have a parent");
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, data)?;
    let mut tmp = Some(tmp);
    while_held(|| {
        let Err(e) = tmp.take().expect("a failed attempt gives the file back").persist(path) else { return Ok(()) };
        tmp = Some(e.file);
        Err(e.error)
    })?;
    Ok(())
}

pub(super) fn read_local(path: &Path) -> std::io::Result<String> {
    while_held(|| std::fs::read_to_string(path))
}

const ATTEMPTS: u32 = 100;
const PAUSE: std::time::Duration = std::time::Duration::from_millis(10);

/// Windows does not replace a file that is open, nor open one that is being replaced: access denied (5),
/// sharing and lock violations (32, 33). Both last a moment.
fn while_held<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 1..ATTEMPTS {
        match op() {
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33)) => std::thread::sleep(PAUSE),
            result => return result,
        }
    }
    op()
}
