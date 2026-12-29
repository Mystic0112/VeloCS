//! Escrita atômica e backup de arquivos do usuário.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const BACKUP_SUFFIX: &str = ".csclient.bak";

/// Onde fica a cópia do arquivo original (`autoexec.cfg` -> `autoexec.cfg.csclient.bak`).
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(BACKUP_SUFFIX);
    path.with_file_name(name)
}

/// Temporário na mesma pasta + rename, para nunca deixar o destino pela metade.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "caminho sem nome de arquivo"))?
        .to_string_lossy();

    let (tmp, mut file) = loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };

    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            fs::rename(&tmp, path)
        });
    if result.is_err() {
        // Melhor esforço: o erro que importa é o da escrita.
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Guarda o conteúdo atual em `backup_path` só se ainda não houver backup.
/// Devolve `true` se criou o backup agora.
fn backup_once(path: &Path, current: &[u8]) -> io::Result<bool> {
    let backup = backup_path(path);
    if backup.exists() {
        return Ok(false);
    }
    write_atomic(&backup, current)?;
    Ok(true)
}

/// Grava `bytes` em `path`. Se o arquivo já existe, faz backup antes da primeira
/// alteração e não toca em nada quando o conteúdo é idêntico. Devolve se gravou.
pub(crate) fn write_with_backup(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    match fs::read(path) {
        Ok(current) if current == bytes => return Ok(false),
        Ok(current) => {
            backup_once(path, &current)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    write_atomic(path, bytes)?;
    Ok(true)
}

pub(crate) fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.cfg");
        write_atomic(&file, b"um").unwrap();
        write_atomic(&file, b"dois").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"dois");
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a.cfg"]);
    }

    #[test]
    fn backup_is_taken_once_before_the_first_change() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("autoexec.cfg");
        fs::write(&file, b"original\xFF").unwrap();

        assert!(write_with_backup(&file, b"v1").unwrap());
        assert!(write_with_backup(&file, b"v2").unwrap());
        assert!(!write_with_backup(&file, b"v2").unwrap());

        assert_eq!(fs::read(&file).unwrap(), b"v2");
        assert_eq!(fs::read(backup_path(&file)).unwrap(), b"original\xFF");
    }

    #[test]
    fn new_files_get_no_backup() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.cfg");
        assert!(write_with_backup(&file, b"novo").unwrap());
        assert!(!backup_path(&file).exists());
    }

    #[test]
    fn missing_target_dir_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nope").join("x.cfg");
        assert!(write_atomic(&file, b"x").is_err());
    }
}
